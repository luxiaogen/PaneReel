use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::{debug, info};

/// After this many consecutive `set_window_position` failures, the engine
/// auto-floats the window and stops trying to tile it. Some windows (UAC
/// dialogs, certain anti-cheat overlays, WireGuard's tunnel manager, etc.)
/// reject SetWindowPos outright; without a circuit breaker we'd spin forever.
const MAX_POSITION_FAILURES: u8 = 3;
use super::{ConfigureIntent, Monitor, MonitorSet, ScrollDirection, SizingMode, WorkspaceLayout};
use crate::backend::{BackendHandle, WindowInfo};
use crate::input::{proportion_px, SizeChange};
use crate::layout::overview_geometry;
use crate::utils::{OutputId, Point, Rect, WindowId};

// What the window rules do to a window: where it opens, how big, what keeps being true of it.
mod rules;
use rules::NO_ALPHA;
mod startup_rules;
// Fullscreen, maximized to the edges, and keeping the place in the strip while a window is either.
mod sizing;
use super::strip::CenterFocusedColumn;
use sizing::DrawMode;
// The windows and workspaces as the IPC event stream describes them (niri's `Window` and `Workspace`).
mod action_dispatch;
mod by_id;
mod focus_actions;
mod foreground;
mod foreground_runtime;
mod insert_move;
mod ipcview;
mod lane_l;
mod scratchpad;
pub use lane_l::FocusLayer;
#[cfg(test)]
mod decor_dpi_tests;
mod float_layer;
#[cfg(test)]
mod float_sizing_parity_tests;
#[cfg(test)]
mod floating_height_parity_tests;
#[cfg(test)]
mod floating_width_list_parity_tests;
#[cfg(test)]
mod lane_f_integration_tests;
mod monitor_actions;
#[cfg(test)]
mod monitor_actions_tests;
#[cfg(test)]
mod recent_admission_focus_parity_tests;
#[cfg(test)]
mod self_resize_parity_tests;
#[cfg(test)]
mod tiled_height_parity_tests;
mod workspace_actions;
#[cfg(test)]
mod workspace_actions_tests;
mod workspace_names;
// What the overlay layer is asked to draw: the focus ring, the border and the shadow of each tile.
mod decor;
mod dnd;
mod float_stack;
mod gestures;
mod interactive;
mod motion;
mod named_config;
mod native_bounds;
mod pins;
mod placement_preview;
pub use native_bounds::NativeBoundsQuery;
mod native_clip;
mod native_move;
mod overview;
mod overview_input;
mod presets;
mod recent;
mod rule_effects;
mod rule_policy;
mod self_resize;
mod source_placement;
mod strip_model;
mod tabs;
mod transitions;
// wiri extension `unified-grid`: one shared horizontal camera per monitor, the
// x-matched vertical moves and the diagonal grid actions.
mod unified_grid;

// ---------------------------------------------------------------------------
// Per-window applied-state cache
// ---------------------------------------------------------------------------

/// Cached Win32 state last applied to a window.
/// Used to skip redundant API calls when nothing has changed.
#[derive(Debug, Clone, PartialEq)]
struct AppliedState {
    rect: Rect,
    /// Packed 0x00RRGGBB; 0xFFFFFFFF = "never set" sentinel.
    border_color: u32,
    /// 0..=255; 0xFFFF = "never set" sentinel stored as u32 for uniformity.
    opacity: u32,
    visible: bool,
    focused: bool,
    /// Last `DWMWA_SYSTEMBACKDROP_TYPE` value applied (0–4).
    /// 0xFFFF_FFFF = "never set" sentinel — triggers the first DWM call.
    backdrop: u32,
    /// The `DWMWA_WINDOW_CORNER_PREFERENCE` last set (0 default, 1 square, 2 round, 3 small
    /// round), `CORNER_UNSET` before anything was decided, `CORNER_NOT_ASKED` when the config
    /// leaves the corners of windows alone.
    corner: u32,
}

/// `AppliedState::corner` before anything was decided.
const CORNER_UNSET: u32 = 0xFFFF_FFFF;
/// `AppliedState::corner` when the config does not ask for a corner radius.
const CORNER_NOT_ASKED: u32 = 0xFFFF_FFFE;

impl AppliedState {
    /// An application can hide its window after our last show. Keep pending hides
    /// intact so the next layout can still post the matching show in order.
    fn check_native_visibility(&mut self, window: WindowId) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

        if self.visible {
            let hwnd = HWND(window.as_isize() as *mut _);
            self.visible = unsafe { IsWindowVisible(hwnd).as_bool() }
                && !crate::backend::cloak::is_cloaked(window.as_isize());
        }
    }

    fn unset() -> Self {
        Self {
            rect: Rect::new(0, 0, 0, 0),
            border_color: 0xFFFF_FFFF,
            opacity: 0xFFFF_FFFF,
            visible: false,
            focused: false,
            backdrop: 0xFFFF_FFFF,
            corner: CORNER_UNSET,
        }
    }
}

/// Where a floating window lives: the monitor and workspace it belongs to, the
/// rectangle it floats at, and its place in the stack of floating windows.
#[derive(Debug, Clone)]
struct FloatHome {
    output: OutputId,
    workspace: i32,
    /// Where the window floats (visible rectangle, screen coordinates).
    rect: Rect,
    position_history: super::floating_position::PositionHistory,
    /// Stable list position for previous-float, independent of raises.
    order: u64,
    /// Position in the float stack: a higher number is raised more recently.
    seq: u64,
    /// Preset order is configured, not necessarily ascending by width.
    width_preset_idx: Option<usize>,
    /// The effective logical list that the remembered width index refers to.
    width_preset_list: Vec<crate::config::types::SizeSpec>,
    height_preset_idx: Option<usize>,
    /// The effective logical list that the remembered height index refers to.
    height_preset_list: Vec<crate::config::types::SizeSpec>,
}

/// A window the user minimized: out of the layout until it comes back, so that the
/// others close the gap it would leave.
#[derive(Debug, Clone)]
struct MinimizedWindow {
    output: OutputId,
    workspace: i32,
    /// Where it sat in its strip.  `None` for a floating window, which keeps its
    /// float state and needs no place to come back to.
    slot: Option<crate::layout::workspace::WindowSlot>,
    /// Identity of the pinned strip, independent of its current edge.
    pin: Option<u64>,
    /// It was fullscreen when it was minimized.
    was_fullscreen: bool,
}

/// A monitor that was unplugged, kept until it comes back so that its windows go back to it.
///
/// While it is away its workspaces live on `host` (niri does the same): the windows keep their
/// columns and their workspace, the empty unnamed workspaces are dropped.  `monitor` is what it
/// looked like when it went, so a window that is still where it was put goes back into the
/// same column of the same workspace.
struct UnpluggedMonitor {
    monitor: Monitor,
    /// The monitor that took the workspaces; `None` when there was none (the last monitor
    /// went): the workspaces wait in `monitor` until another one appears.
    host: Option<OutputId>,
    /// Where each workspace went on the host: (id on the unplugged monitor, id on the host).
    moved: Vec<(i32, i32)>,
    /// The floating windows of the monitor: their workspace and rectangle there.
    floats: HashMap<WindowId, (i32, Rect)>,
    /// The minimized windows of the monitor: their workspace there.
    minimized: HashMap<WindowId, i32>,
}

/// What the window that has the keyboard focus looks like to the engine.
///
/// Built from `GetForegroundWindow()`: the window itself and the root of its
/// owner chain (a dialog or popup is owned by the application window wiri
/// manages), plus whether it is something wiri never acts on (the desktop, the
/// taskbar, wiri's own windows).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ForegroundWindow {
    pub hwnd: isize,
    pub root_owner: isize,
    pub ignorable: bool,
}

/// The application window that `hwnd` belongs to: the end of its owner chain (a
/// dialog or popup is owned by the window that opened it).
///
/// `GetAncestor(GA_ROOTOWNER)` alone is not enough: it follows `GetParent`, which
/// reports the owner only for `WS_POPUP` windows.  A dialog without that style (a
/// WinForms or WPF form shown with an owner) would be its own root.  So the owner
/// chain is walked with `GetWindow(GW_OWNER)` first, and `GA_ROOTOWNER` then
/// resolves what is left (a child window, or a popup owned through its parent).
pub fn root_owner_of(hwnd: isize) -> isize {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetWindow, GA_ROOTOWNER, GW_OWNER};
    unsafe {
        let mut current = HWND(hwnd as *mut std::ffi::c_void);
        // Owner chains are short; the bound only guards against a cycle.
        for _ in 0..16 {
            match GetWindow(current, GW_OWNER) {
                Ok(owner) if !owner.0.is_null() => current = owner,
                _ => break,
            }
        }
        let root = GetAncestor(current, GA_ROOTOWNER);
        if root.0.is_null() {
            current.0 as isize
        } else {
            root.0 as isize
        }
    }
}

/// Read the OS foreground window.  `None` when no window has the focus.
pub fn query_foreground() -> Option<ForegroundWindow> {
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId,
    };
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return None;
        }
        let mut class = [0u16; 128];
        let len = GetClassNameW(fg, &mut class).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..len.min(class.len())]);
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        let own = pid != 0 && pid == GetCurrentProcessId();
        Some(ForegroundWindow {
            hwnd: fg.0 as isize,
            root_owner: root_owner_of(fg.0 as isize),
            ignorable: own
                || matches!(
                    class.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ),
        })
    }
}

/// The managed window an action acts on, and which layer it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionTarget {
    /// The window wiri manages (an application's main window).
    pub window: WindowId,
    /// It floats instead of sitting in a column.
    pub floating: bool,
    /// The window that really has the keyboard focus: `window` itself, or a
    /// dialog / popup it owns.
    pub focus_hwnd: isize,
}

impl ActionTarget {
    fn tile(window: WindowId) -> Self {
        Self {
            window,
            floating: false,
            focus_hwnd: window.as_isize(),
        }
    }

    fn float(window: WindowId) -> Self {
        Self {
            window,
            floating: true,
            focus_hwnd: window.as_isize(),
        }
    }
}

/// Parse a `"#RRGGBB"` color string to a packed `0x00RRGGBB` u32.
/// Returns `0xFFFF_FFFF` (sentinel) on parse failure.
fn parse_color_to_u32(color_hex: &str) -> u32 {
    if let Some(color) = crate::config::types::parse_color(color_hex) {
        let [r, g, b, _a] = color;
        ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    } else {
        0xFFFF_FFFF
    }
}

/// The rect to give a tile whose layout rect is `rect` while `view` is what is
/// on screen.  A tile that intersects the view keeps its rect.  One that lies
/// completely outside is parked at `park_y` (below every monitor) at the left
/// edge of the view, keeping its size, so that it is out of sight on every
/// monitor and its rect does not change while the strip is scrolled.
fn parked_rect(rect: Rect, view: Rect, park_y: i32) -> Rect {
    if rect.intersects(view) {
        rect
    } else {
        Rect::new(view.loc.x, park_y, rect.size.w, rect.size.h)
    }
}

/// Preserve the column model. Only a real size limit on a partially
/// exposed tile calls for native minimization. Fully offscreen tiles park.
fn clip_to_view(tile: Rect, view: Rect, minimum: (u32, u32), park_y: i32) -> Option<Rect> {
    let Some(visible) = overview_geometry::intersect(tile, view) else {
        return Some(Rect::new(view.loc.x, park_y, tile.size.w, tile.size.h));
    };
    // A width change can also change the app's minimum height (and vice versa).
    if visible != tile && (visible.size.w < minimum.0 || visible.size.h < minimum.1) {
        return None;
    }
    Some(visible)
}

// Edge-owned minimizes retain their tile. User minimizes remove it via MinimizedWindow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeState {
    Minimizing,
    Auto,
    Restoring,
    Manual,
    Moving,
    Clipped {
        target: Rect,
        view: Rect,
        due: Option<std::time::Instant>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EdgeAction {
    Place(Rect),
    Restore(Rect),
    Minimize,
    Hold,
}

impl EdgeState {
    fn owns_minimize(self) -> bool {
        matches!(self, Self::Minimizing | Self::Auto | Self::Restoring)
    }
}

fn edge_limits(native: (u32, u32), observed: (u32, u32)) -> (u32, u32) {
    (native.0.max(observed.0), native.1.max(observed.1))
}

fn edge_inset(rect: Rect, minimum: (u32, u32), inset: i32) -> i32 {
    let spare = rect
        .size
        .w
        .saturating_sub(minimum.0.max(1))
        .min(rect.size.h.saturating_sub(minimum.1.max(1)));
    inset.min((spare / 2) as i32)
}

fn edge_plan(
    tile: Rect,
    view: Rect,
    minimum: (u32, u32),
    moving: bool,
    prior: Option<EdgeState>,
    park_y: i32,
) -> EdgeAction {
    // Serialize asynchronous requests. START or END will reapply the latest geometry.
    let auto = prior == Some(EdgeState::Auto);
    if matches!(prior, Some(EdgeState::Minimizing | EdgeState::Restoring))
        || (auto && !tile.intersects(view))
    {
        return EdgeAction::Hold;
    }
    match clip_to_view(tile, view, minimum, park_y) {
        Some(r) if auto => EdgeAction::Restore(r),
        Some(r) => EdgeAction::Place(r),
        None if auto => EdgeAction::Hold,
        // The taskbar wins while the camera catches up with the selected column.
        None if prior == Some(EdgeState::Manual) => {
            let w = tile.size.w.min(view.size.w);
            let h = tile.size.h.min(view.size.h);
            EdgeAction::Place(Rect::new(
                tile.loc.x.clamp(view.loc.x, view.right() - w as i32),
                tile.loc.y.clamp(view.loc.y, view.bottom() - h as i32),
                w,
                h,
            ))
        }
        None if moving => {
            EdgeAction::Place(Rect::new(view.loc.x, park_y, tile.size.w, tile.size.h))
        }
        None => EdgeAction::Minimize,
    }
}

// A larger window that still fits is fine. Remember the offending axes only.
fn refused_edge_minimum(target: Rect, view: Rect, actual: Rect) -> Option<(u32, u32)> {
    let wide = actual.size.w > target.size.w
        && (actual.loc.x < view.loc.x || actual.right() > view.right());
    let tall = actual.size.h > target.size.h
        && (actual.loc.y < view.loc.y || actual.bottom() > view.bottom());
    (wide || tall).then_some((
        if wide { actual.size.w } else { 0 },
        if tall { actual.size.h } else { 0 },
    ))
}

/// State stored while overview mode is active.
///
/// Wraps the current camera zoom with the vertical positions of every workspace
/// section.  `zoom` is the camera zoom niri draws at (`overview { zoom }`, animated
/// from 1.0 while the overview opens) and `workspace_offsets` is each workspace's
/// `y` in the stack, in visible order, as computed by
/// [`crate::layout::overview_geometry::workspace_rects`].  Empty workspaces keep
/// their slot: niri's stack has one entry per workspace, so dropping them would
/// shift every neighbour.
///
/// `overview_zoom()` returns the `zoom` field for back-compat so existing
/// consumers (and tests) keep working.
#[derive(Debug, Clone)]
pub struct OverviewState {
    /// The camera scale factor applied to every workspace. 1.0 = normal view;
    /// `overview { zoom }` (clamped to niri's 0.0001..=0.75) when fully open.
    pub zoom: f64,
    /// Y-offset (screen pixels) of each workspace section, in visible order.
    /// Pairs of `(workspace_id, y)` are stored so `calculate_positions` can map an
    /// arbitrary workspace back to its slot.
    pub workspace_offsets: Vec<(i32, i32)>,
}

impl OverviewState {
    /// Convenience constructor used in tests + as a fallback when no per-workspace
    /// stacking info is available (single-workspace overview).
    pub fn new(zoom: f64) -> Self {
        Self {
            zoom,
            workspace_offsets: Vec::new(),
        }
    }
}

/// How column widths are determined
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnWidthMode {
    /// Fixed width in pixels — each column keeps its configured width when windows are added.
    /// Preserves niri's "no resize on add" scrollable-tiling invariant. Set via config.
    Fixed,
    /// Proportional to monitor width (fill the screen). Adding a window resizes all columns.
    /// NOTE: Proportional violates niri's "no resize on add" invariant. The
    /// default in `LayoutConfig::default()` is `Fixed` for niri-faithful behaviour;
    /// `Proportional` is retained for users who explicitly opt in via config.
    /// Overview zoom works correctly in both modes (verified by
    /// `test_calculate_positions_fixed_overview_zoom`).
    Proportional,
}

/// How the focused-window DWM border colour is sourced.
///
/// `Fixed("#hex")` (the historic behaviour) parses a colour literal up
/// front and paints it on every focused tile.  `WindowsAccent` defers
/// resolution until paint time and reads the live OS accent colour from
/// `HKCU\Software\Microsoft\Windows\DWM\AccentColor`, cached for 30 s by
/// [`crate::backend::accent`].  When the accent read fails the engine
/// falls back to the configured `border_color_focused` literal so the
/// user always gets *some* visible focus indicator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BorderColorMode {
    /// Use the literal `#rrggbb` (or `#rrggbbaa`) stored in
    /// `border_color_focused`.  This is the default.
    Fixed,
    /// Read the Windows system accent colour each call (cached) and use
    /// that as the focused-border colour.  Falls back to the
    /// `border_color_focused` literal when the registry lookup fails.
    WindowsAccent,
}

impl Default for BorderColorMode {
    fn default() -> Self {
        BorderColorMode::Fixed
    }
}

/// Configuration for layout behavior
#[derive(Debug, Clone)]
pub struct LayoutConfig {
    pub column_width: u32,
    pub column_width_mode: ColumnWidthMode,
    pub default_tabbed: bool,
    /// niri `debug { strict-new-window-focus-policy }`: a new window is focused only when Windows
    /// itself gave it the foreground (see `rules::new_window_activation`).
    pub strict_new_window_focus_policy: bool,
    pub center_focused_column: CenterFocusedColumn,
    pub always_center_single_column: bool,
    pub preset_column_widths: Vec<crate::config::types::SizeSpec>,
    /// `preset-window-heights`: the per-window height presets of
    /// `switch-preset-window-height` (empty = niri's default thirds/half/two thirds).
    pub preset_window_heights: Vec<crate::config::types::SizeSpec>,
    /// `empty-workspace-above-first`: keep an empty workspace above the first one.
    pub empty_workspace_above_first: bool,
    /// wiri extension `unified-grid`: all workspace rows of a monitor share one
    /// horizontal camera, so vertical moves land on the x-matched column. Off by
    /// default, which keeps niri's one-camera-per-row behaviour exactly.
    pub unified_grid: bool,
    /// wiri extension `unified-grid-chord-ms`: the window in which two arrow presses
    /// merge into one diagonal action, in milliseconds, measured from the input events'
    /// own timestamps. `0` disables merging.
    pub unified_grid_chord_ms: u32,
    /// `fullscreen-backdrop-color`: the colour behind a fullscreen window, as `#rrggbb(aa)`.
    pub fullscreen_backdrop_color: Option<String>,
    pub default_column_width: Option<Option<crate::config::types::SizeSpec>>,
    /// Proportional mode only: never split the view among more than this many
    /// columns.  With 3, one window fills the screen, two share it, three get a
    /// third each, and a fourth window scrolls in instead of squeezing every
    /// column narrower.  0 = no limit (the columns shrink to the `column_width`
    /// floor, which is the historic behaviour).
    pub max_visible_columns: u32,
    pub column_gap: i32,
    pub window_gap: i32,
    pub border_width: i32,
    pub border_color: String,
    pub border_color_focused: String,
    /// How `border_color_focused` is sourced.  When set to
    /// [`BorderColorMode::WindowsAccent`], the engine ignores the
    /// literal in `border_color_focused` for normal painting and reads
    /// the live OS accent colour each pass (with caching) — the literal
    /// is still used as a fallback when the registry lookup fails.
    pub border_color_focused_mode: BorderColorMode,
    pub outer_gaps: (i32, i32, i32, i32),
    pub focus_ring_width: i32,
    pub focus_ring_color: String,
    pub dim_unfocused: f32,
    pub scroll_step: i32,
    /// Strip native window frame (caption/thick frame/sysmenu) from tiled windows.
    /// Off by default: native frames cause some apps (Cascadia/Windows Terminal,
    /// Edge, certain Electron) to render their content area black until they
    /// receive a paint message. With frames intact those apps render correctly
    /// at the cost of slightly inset client area.
    pub strip_frame: bool,
    /// When `true`, re-enable the DWM drop shadow on each tile by extending
    /// the frame into the client area by 1 px along the top edge.  When
    /// `false`, reset all frame margins to 0 (the default — no shadow).  See
    /// `TilingEngine::apply_shadow_for_window` for the per-window mechanics.
    pub shadow_enable: bool,
    /// niri-parity "smart borders" (a.k.a. `disable-when-only-one-window`).
    /// When `true` and the active workspace contains exactly one column with
    /// exactly one tile, the per-tile DWM border color is forced to the
    /// "no colour" sentinel (`0xFFFFFFFF` / `DWMWA_COLOR_NONE`) so the user
    /// gets the full tile rect without a coloured outline.  Defaults to
    /// `false` to preserve the historic always-bordered behaviour.
    pub smart_borders: bool,
    /// Border colour for windows in the "urgent" state (e.g. WM_FLASHWINDOW).
    /// Painted in place of the normal / focused colour when the window is in
    /// `urgent_windows`.  Defaults to material-red-600 (`#e53935`).
    pub border_color_urgent: String,
    /// DWM system backdrop to apply to every tiled window via
    /// `DWMWA_SYSTEMBACKDROP_TYPE` (attribute 38, Windows 11 22H2+).
    /// Accepted values: `"auto"` (0), `"none"` (1), `"mica"` (2),
    /// `"acrylic"` (3), `"tabbed"` (4).  Defaults to `"auto"` which
    /// lets Windows choose (usually no backdrop for non-UWP apps).
    pub backdrop: String,

    // ---- screen-area reservation for external bars / panels ----
    /// Pixels reserved at the top of every monitor's tiling work area.
    /// Applied before outer_gaps.  Set statically via `layout { reserve-top N }`
    /// or dynamically via the `reserve_area` IPC message.  Default 0.
    pub reserve_top: i32,
    /// Pixels reserved at the bottom of every monitor's tiling work area.
    pub reserve_bottom: i32,
    /// Pixels reserved at the left of every monitor's tiling work area.
    pub reserve_left: i32,
    /// Pixels reserved at the right of every monitor's tiling work area.
    pub reserve_right: i32,
    /// Derived physical struts. Canonical logical/physical units live in `full_config`.
    /// `None` preserves the standalone engine's legacy physical reservation API.
    pub projected_struts: Option<crate::config::Edges<f64>>,
    /// Scale of a canonical projection; standalone engine configs use physical sizes.
    pub projection_scale: Option<f64>,
    /// What the overlay layer draws around the windows (niri's `focus-ring`, `border`,
    /// `shadow`, `insert-hint` and `tab-indicator`).
    pub effects: crate::config::Effects,
    /// niri `layout { background-color }` (also where the deprecated per-output key maps):
    /// the overview host paints it behind the workspaces unless `overview { backdrop-color }`
    /// is set.  Windows owns the desktop behind the tiled windows themselves.
    pub background_color: Option<crate::config::effects::Rgba8>,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            column_width: 500,
            column_width_mode: ColumnWidthMode::Fixed,
            default_tabbed: false,
            strict_new_window_focus_policy: false,
            center_focused_column: CenterFocusedColumn::Never,
            always_center_single_column: false,
            preset_column_widths: Vec::new(),
            preset_window_heights: Vec::new(),
            empty_workspace_above_first: false,
            unified_grid: false,
            unified_grid_chord_ms: 150,
            fullscreen_backdrop_color: None,
            default_column_width: None,
            max_visible_columns: 0,
            column_gap: 16,
            window_gap: 12,
            border_width: 4,
            border_color: "#333333".to_string(),
            border_color_focused: "#3381d9".to_string(),
            border_color_focused_mode: BorderColorMode::Fixed,
            outer_gaps: (8, 8, 8, 8),
            focus_ring_width: 3,
            focus_ring_color: "#3381d9".to_string(),
            dim_unfocused: 1.0,
            scroll_step: 200,
            strip_frame: false,
            shadow_enable: false,
            smart_borders: false,
            border_color_urgent: "#e53935".to_string(),
            backdrop: "auto".to_string(),
            reserve_top: 0,
            reserve_bottom: 0,
            reserve_left: 0,
            reserve_right: 0,
            projected_struts: None,
            projection_scale: None,
            effects: crate::config::Effects::default(),
            background_color: None,
        }
    }
}

impl LayoutConfig {
    /// The space between the edge of a tile and its window: the width of the `border`, which
    /// is 0 when the border is off.
    pub fn border_inset(&self) -> i32 {
        self.border_width.max(0)
    }

    /// The scale this view was projected at; a standalone (unprojected) engine config is 1.
    pub fn output_scale(&self) -> f64 {
        crate::layout::metrics::valid_scale(self.projection_scale.unwrap_or(1.0))
    }

    /// [`Self::border_inset`] of a window whose rules carry a `border {}` override, in the
    /// physical pixels of the output this view belongs to.
    pub fn border_inset_with(&self, rule: &crate::window::rule_effects::RingOverride) -> i32 {
        rule.inset(
            &self.effects.border,
            self.border_inset(),
            self.output_scale(),
        )
    }

    pub fn from_config(config: &crate::config::Config) -> Self {
        Self::from_config_at_scale(config, 1.0)
    }

    pub fn from_config_at_scale(config: &crate::config::Config, scale: f64) -> Self {
        let mut lc = Self::default();
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        lc.projection_scale = Some(scale);
        let spacing = crate::layout::metrics::project_spacing(&config.layout, scale);
        // inner_gaps controls spacing between columns and between stacked tiles
        // Always apply (even if 0, user explicitly set it)
        lc.column_gap = spacing.inner_gap_px;
        lc.window_gap = spacing.inner_gap_px;
        // outer_gaps controls padding around the edge of the monitor
        // Always apply from config
        let og = spacing.outer_gap_px;
        lc.outer_gaps = (og, og, og, og);
        // The border block says how much room every window leaves around itself: its width,
        // none when the border is off.
        lc.effects = config.layout.effects.clone();
        // Logical to physical pixels for THIS output, niri's tile.rs:244,252-257.
        lc.border_width = if lc.effects.border.off {
            0
        } else {
            crate::layout::metrics::ring_width_px(lc.effects.border.width, scale)
        };
        if !config.layout.border_color.is_empty() {
            lc.border_color = config.layout.border_color.clone();
        }
        if !config.layout.border_color_focused.is_empty() {
            // Recognise the special "accent" / "windows-accent" sentinels
            // (wallpaper-aware focused border).  When the user writes a
            // sentinel we flip the mode and keep the fallback colour at
            // its default `#3381d9` so a failed registry lookup still
            // paints a visible focus indicator.
            let raw = config.layout.border_color_focused.trim().to_lowercase();
            if raw == "accent" || raw == "windows-accent" || raw == "system-accent" {
                lc.border_color_focused_mode = BorderColorMode::WindowsAccent;
                // Leave `border_color_focused` at its default literal so
                // the fallback path still has a sane colour to paint.
            } else {
                lc.border_color_focused = config.layout.border_color_focused.clone();
                lc.border_color_focused_mode = BorderColorMode::Fixed;
            }
        }
        lc.focus_ring_width = if lc.effects.focus_ring.off {
            0
        } else {
            crate::layout::metrics::ring_width_px(lc.effects.focus_ring.width, scale)
        };
        if !config.layout.focus_ring_color.is_empty() {
            lc.focus_ring_color = config.layout.focus_ring_color.clone();
        }
        if config.layout.dim_unfocused < 1.0 {
            lc.dim_unfocused = config.layout.dim_unfocused;
        }
        lc.scroll_step = config.layout.scroll_step as i32;
        lc.column_width = config.layout.column_width;
        lc.max_visible_columns = config.layout.max_visible_columns;
        lc.default_tabbed = config.layout.default_column_display == "tabbed";
        lc.strict_new_window_focus_policy = config.debug.strict_new_window_focus_policy;
        lc.column_width_mode = match config.layout.column_width_mode.as_str() {
            "fixed" => ColumnWidthMode::Fixed,
            _ => ColumnWidthMode::Proportional,
        };
        lc.center_focused_column = match config.layout.center_focused_column.as_str() {
            "always" => CenterFocusedColumn::Always,
            "on-overflow" => CenterFocusedColumn::OnOverflow,
            _ => CenterFocusedColumn::Never,
        };
        lc.always_center_single_column = config.layout.always_center_single_column;
        lc.preset_column_widths = config.layout.preset_column_widths.clone();
        lc.preset_window_heights = config.layout.preset_window_heights.clone();
        lc.empty_workspace_above_first = config.layout.empty_workspace_above_first;
        lc.unified_grid = config.layout.unified_grid;
        lc.unified_grid_chord_ms = config.layout.unified_grid_chord_ms.min(1000);
        lc.fullscreen_backdrop_color = config.layout.fullscreen_backdrop_color.clone();
        lc.default_column_width = config.layout.default_column_width;
        lc.strip_frame = config.layout.strip_frame;
        lc.shadow_enable = config.layout.shadow_enable;
        lc.smart_borders = config.layout.smart_borders;
        if !config.layout.border_color_urgent.is_empty() {
            lc.border_color_urgent = config.layout.border_color_urgent.clone();
        }
        // `backdrop` is engine-only and has no counterpart in the flat KDL
        // LayoutConfig; callers set it directly on the LayoutConfig after
        // calling from_config() if they need a non-default value.
        lc.projected_struts = Some(spacing.struts_px);
        // Compatibility views only; no canonical value is reconstructed from these.
        lc.reserve_top = spacing.struts_px.top.round() as i32;
        lc.reserve_bottom = spacing.struts_px.bottom.round() as i32;
        lc.reserve_left = spacing.struts_px.left.round() as i32;
        lc.reserve_right = spacing.struts_px.right.round() as i32;
        lc.background_color = config
            .layout
            .background_color
            .as_deref()
            .and_then(crate::config::parse_css_color);
        lc
    }
}

/// Column width presets for niri-style cycling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnWidthPreset {
    OneQuarter,    // ~25 % of work_rect
    OneThird,      // ~33 % of work_rect
    Half,          // 50 %
    TwoThirds,     // ~67 %
    ThreeQuarters, // ~75 %
    Full,          // 100 %
    /// niri's `switch-preset-column-width`: the next of a third, a half and two thirds.
    Cycle,
}

/// The side of a window a size change applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeAxis {
    Width,
    Height,
}

/// Direction for relative workspace navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceDirection {
    Next,
    Previous,
}

/// Routing target for `add_window_with_target`.
#[derive(Debug, Clone)]
pub enum AddWindowTarget {
    /// Default behaviour — place on the active workspace of the focused monitor.
    Auto,
    /// Place on the active workspace of the given monitor.
    Output(OutputId),
    /// Place on a specific workspace on the given monitor.
    /// If the workspace does not exist it is created.
    Workspace { output: OutputId, workspace_id: i32 },
    /// Insert as a tile in an existing column on the given monitor/workspace.
    /// If `column_idx` is out of range a new column is appended.
    Column {
        output: OutputId,
        workspace_id: i32,
        column_idx: usize,
    },
    /// Place as a new column immediately to the right of the column containing `other_wid`.
    NextTo(WindowId),
}

/// The main tiling engine that manages monitors, workspaces, and window positions
pub struct TilingEngine {
    monitors: MonitorSet<OutputId, Monitor>,
    config: LayoutConfig,
    /// Per-monitor layout overrides resolved from
    /// `output.layout_override` blocks at config-load time.  When an
    /// `OutputId` has an entry here, `effective_config(oid)` returns a
    /// reference to the per-monitor `LayoutConfig`; otherwise it falls
    /// through to the global `self.config`.
    config_per_monitor: HashMap<OutputId, LayoutConfig>,
    /// Resolved global -> output -> named-workspace layouts (by workspace name, then by
    /// connected output), including those of inactive workspaces.
    config_per_workspace: named_config::WorkspaceLayouts,
    tiled_windows: HashMap<WindowId, WindowInfo>,
    fullscreen_windows: HashSet<WindowId>,
    floating_windows: HashSet<WindowId>,
    /// Where each floating window lives (monitor + workspace), the rectangle it
    /// floats at and its place in the float stack.  Every id in `floating_windows`
    /// is expected to have an entry; a float without one (a test that fills the set
    /// directly) is treated as living on the focused monitor's active workspace.
    float_homes: HashMap<WindowId, FloatHome>,
    scratchpad: HashMap<WindowId, scratchpad::State>,
    /// Only populated during a native application's caption/edge modal loop.
    native_moves: HashMap<WindowId, Rect>,
    /// The geometry a window had the last time it floated, so that floating it
    /// again puts it back where the user left it.
    float_memory: HashMap<WindowId, Rect>,
    /// Source of `FloatHome::seq`.
    float_seq: u64,
    /// Windows the user minimized, with the place they come back to.  They stay in
    /// `tiled_windows` (wiri still knows them) but are in no column.
    minimized: HashMap<WindowId, MinimizedWindow>,
    edge_states: HashMap<WindowId, EdgeState>,
    edge_minimums: HashMap<WindowId, (u32, u32)>,
    held_sources: HashMap<WindowId, source_placement::HeldSource>,
    /// The monitors that were unplugged, until they come back (or for good: the windows
    /// they held are on another monitor meanwhile).
    unplugged: HashMap<OutputId, UnpluggedMonitor>,
    /// How the windows of inactive workspaces are hidden (from the config; the backend has
    /// its own copy of the setting).
    hide_method: crate::backend::cloak::HideMethod,
    /// When wiri hid each window of an inactive workspace.
    hidden_since: HashMap<WindowId, std::time::Instant>,
    /// `restore_all` has put everything back: the process is on its way out, and no layout
    /// pass may hide, move or cloak a window again (the 750 ms reconciler and the IPC server
    /// run until the process ends, and a pass between the restore and the exit used to hide
    /// the windows of the other workspaces once more).
    shut_down: bool,
    window_sizing: HashMap<WindowId, SizingMode>,
    saved_styles: HashMap<WindowId, u32>,
    saved_ex_styles: HashMap<WindowId, u32>,
    window_rules: Vec<crate::config::WindowRule>,
    /// Global matcher context until the one startup timeout; not an admission flag.
    startup_rules: startup_rules::StartupRules,
    /// Which kinds of window state the rules depend on (the title, the focus, floating,
    /// urgency, an `app-id`): a change of one makes the engine look at the rules again.
    rule_flags: rules::RuleFlags,
    /// What the rules last decided for each managed window, and the facts about the window
    /// they were decided from.
    rule_state: HashMap<WindowId, rules::RuleState>,
    /// The size limits the rules put on each window (the master copy: the tiles carry a copy
    /// that `sync_min_widths` refreshes, as a tile is made anew when its window moves).
    rule_limits: HashMap<WindowId, rules::RuleLimits>,
    /// The height in pixels a rule asks for the tile of each window (`default-window-height`).
    rule_heights: HashMap<WindowId, u32>,
    /// Windows whose window-rule opacity `toggle-window-rule-opacity` switched off: the
    /// window shows at the engine's own alpha (dimming only) until it is toggled back.  A
    /// reload of the rules does not forget it (niri's toggle is a per-window override).
    opacity_overridden: HashSet<WindowId>,
    /// Which focus layer the focus is in (`focus-floating` / `focus-tiling`): the
    /// `switch-focus-between-floating-and-tiling` action toggles this.  `None` until the
    /// first layer action or a floating window is focused.
    focus_layer: Option<crate::layout::FocusLayer>,
    /// Windows that opened with `open-focused false`, for the first focus report they get.
    unfocused_opens: HashMap<WindowId, rules::UnfocusedOpen>,
    /// The device name of each monitor (`\\.\DISPLAY1`), as told by `set_output_name`.
    output_names: HashMap<OutputId, String>,
    /// Existing startup/reload output identities, reused without querying Windows.
    output_identities: Vec<crate::backend::outputs::OutputIdentity>,
    /// Windows maximized to the edges of the work area (niri `maximize-window-to-edges`).
    maximized_edges: HashSet<WindowId>,
    /// The windows of `fullscreen_windows` that went fullscreen on their own (a video player,
    /// F11): their frame is not touched, and wiri follows them out of fullscreen.
    app_fullscreen: HashSet<WindowId>,
    /// Native fullscreen style state for tabs: hidden siblings defer changes until
    /// selected. False means inherited fullscreen has not stripped this HWND yet.
    tab_sizing_styles: HashMap<WindowId, bool>,
    /// Windows whose column was made as wide as the view by sizing. Every tab keeps
    /// ownership, so splitting it into a new column preserves width restoration.
    slot_forced: HashSet<WindowId>,
    /// A window that maximized itself was asked to give up the native state; the value is
    /// whether it is to be maximized to the edges once it has.
    unzoom_pending: HashMap<WindowId, bool>,
    /// Tiles that are in the strip only because a floating window was made fullscreen or
    /// maximized to the edges (niri `Tile::restore_to_floating`, tile.rs:62-63). Leaving the
    /// state floats the window again. The value is the work area its remembered float
    /// position is relative to (niri stores that position as a fraction of it).
    restore_to_floating: HashMap<WindowId, Rect>,
    /// When each fullscreen window went fullscreen.
    fullscreen_since: HashMap<WindowId, std::time::Instant>,
    /// When wiri last took each window out of a fullscreen it made (giving the window its frame
    /// back), see `sizing::FULLSCREEN_SETTLE`.
    fullscreen_left_at: HashMap<WindowId, std::time::Instant>,
    full_config: Option<crate::config::Config>,
    /// Runtime IPC requests are physical, including explicit zero, and survive reloads.
    runtime_reservations: crate::config::Edges<Option<i32>>,
    recent: recent::RecentState,
    animation: crate::layout::AnimationManager,
    /// Overview mode: None = normal, Some(state) = zoomed out (all workspaces stacked).
    /// See `OverviewState` for the per-workspace Y-offset layout.
    overview: Option<OverviewState>,
    overview_camera: overview::OverviewCamera,
    /// Counts of consecutive `set_window_position` failures per window.
    /// After `MAX_POSITION_FAILURES` attempts the window is auto-floated and
    /// removed from the tile layout so it stops thrashing the Win32 API.
    failed_position: HashMap<WindowId, u8>,
    /// Last window activated via SetForegroundWindow — avoids spamming the API on every layout pass.
    last_activated: Option<WindowId>,
    /// The window the OS last reported as the foreground one (managed or not, tiled
    /// or floating).  Floating windows are not in the focus ring, so this is how
    /// `toggle_floating` finds the floating window the user is looking at.
    os_foreground: Option<WindowId>,
    /// The live-focus broadcast `converge_live_focus` queued for the IPC server (one slot:
    /// a newer convergence replaces an undelivered older one; the stream's state diff
    /// already tells subscribers the latest focus).
    live_focus_notice: parking_lot::Mutex<Option<foreground_runtime::LiveFocusNotice>>,
    /// The window whose live-focus broadcast `converge_live_focus` made, so the native
    /// notice that may still follow for the same window is not broadcast a second time.
    /// Cleared by any other live focus change.
    converged_broadcast: Option<WindowId>,
    /// Set while a `*ById` action runs: nothing may hand the foreground to the engine focus.
    activation_suppressed: bool,
    /// IPC focus history uses a monotonic daemon-local clock, never wall time.
    focus_timestamps: HashMap<WindowId, std::time::Duration>,
    focus_epoch: std::time::Instant,
    last_focus_stamp: std::time::Duration,
    /// Optional channel to dispatch backend operations as `LayoutRequest`s instead of
    /// direct calls. When set, a sibling task on the backend drains this channel.
    /// When None, the engine continues to call `BackendApi` methods directly.
    ///
    /// Currently `apply_layout_for_monitor` still uses direct calls because it
    /// needs immediate ok/err feedback (to track `failed_position`). For one-shot
    /// best-effort operations (close, minimize, show/hide) the caller can opt in
    /// via `dispatch_request`. The drainer is wired in `main.rs`.
    layout_request_tx: Option<tokio::sync::mpsc::UnboundedSender<crate::backend::LayoutRequest>>,
    /// Per-window cache of last-applied Win32 state. Used to skip redundant
    /// DwmSetWindowAttribute / SetLayeredWindowAttributes / SetWindowPos calls.
    applied_state: HashMap<WindowId, AppliedState>,
    /// The overlay layer that draws the focus ring, the border and the shadow (and the tab
    /// indicator and insert hint): `None` in tests and until the daemon installs one.
    decor: Option<Arc<dyn crate::overlay::decor::DecorSink>>,
    /// Original window bounds at first registration. Used to restore windows
    /// when wiri exits so the user gets their layout back.
    original_bounds: HashMap<WindowId, Rect>,
    /// The narrowest each window can be made (a visible width in pixels, what the window
    /// answers to `WM_GETMINMAXINFO`).  The tiles carry a copy for the layout; this is
    /// the master, because a tile is made anew when its window moves to another workspace.
    window_min_widths: HashMap<WindowId, u32>,
    /// How many times a window was asked for its minimum width (it may not answer in time
    /// when it has just been created).
    min_width_queries: HashMap<WindowId, u8>,
    native_bounds_cache: HashMap<WindowId, native_bounds::NativeBoundsCache>,
    native_bounds_generation: u64,
    // ---- Item 2: always-on-top tracking ----
    /// Windows that have been pinned as HWND_TOPMOST via toggle_always_on_top_for_focused.
    always_on_top: HashSet<WindowId>,
    // ---- Item 3: auto-tile threshold ----
    /// When Some(n), `apply_layout_for_monitor` auto-engages overview zoom on
    /// any workspace with more than n columns (provided we're not already in
    /// overview). Pass `None` to disable.
    pub auto_tile_threshold: Option<usize>,
    // ---- Item 4: auto-tile zoom ----
    /// Separate from `overview`, this holds an auto-computed zoom factor for
    /// when `auto_tile_threshold` is exceeded.  `calculate_positions` consults
    /// this alongside `overview` so the user's manual overview state is not
    /// overwritten.  `None` = no auto-zoom active.
    auto_tile_zoom: Option<f64>,
    // ---- Item 5: urgent-window tracking ----
    /// Windows marked urgent (e.g. via WM_FLASHWINDOW or external hook).
    /// Populated by mark_urgent / cleared by clear_urgent.
    urgent_windows: HashSet<WindowId>,
    /// Original foreign-window regions, allocated only for opt-in geometry clipping.
    native_clips: native_clip::ClipState,
    /// Windows whose DWM shadow state has already been applied this session.
    /// `apply_shadow_for_window` is a one-shot per-HWND call: re-issuing the
    /// `DwmExtendFrameIntoClientArea` margins on every layout pass causes some
    /// apps (notably Windows Terminal) to render their content area black
    /// until they receive a fresh paint message, so we record the desired
    /// state once and skip subsequent calls until the window is destroyed.
    shadow_applied: HashSet<WindowId>,
    /// Windows that have had `DwmEnableBlurBehindWindow` applied at least
    /// once.  Tracked so the engine only calls into DWM once per HWND
    /// lifetime — re-issuing the blur on every layout pass is unnecessary
    /// and risks the same flicker behaviour that motivated `shadow_applied`.
    /// Entries are dropped in `remove_window` so a re-add re-applies blur.
    blur_applied: HashSet<WindowId>,
    /// Optional DWM-thumbnail overview sink.  When `Some`, overview
    /// mode leaves the real HWNDs alone and routes per-tile positioning
    /// to this sink (which composites live thumbnails into a transparent
    /// fullscreen host window via `DwmRegisterThumbnail`).  When `None`,
    /// the engine falls back to the historic behaviour of resizing the
    /// live HWND on each overview pass — this remains the path used by
    /// unit tests that don't stand up a Win32 sink.
    ///
    /// Wired by `main.rs` via [`Self::install_thumbnail_overview`].
    pub(crate) thumbnail_overview:
        Option<std::sync::Arc<dyn crate::overlay::ThumbnailOverviewSink>>,
    /// True while niri-style interactive resize mode is engaged
    /// (`Action::EnterResizeMode`).  Arrow keys with no modifier are
    /// intercepted by the WM_HOTKEY dispatcher to grow/shrink the focused
    /// column / tile, and Escape exits the mode.  Defaults to `false`.
    pub resize_mode: bool,
    focus_history: focus_actions::FocusHistory,
    foreground_observations: foreground::ForegroundReducer,
    pending_previous: Option<(WindowId, u64)>,
    // ---- Item 1: per-window animation-to-target rects ----
    /// Per-window in-flight position animations: (start_rect, target_rect, start_time, duration).
    /// Populated by `apply_layout_for_monitor` when a tile's target rect differs from its
    /// last applied state and animations are enabled. Drained by `tick_animations`.
    animating_rects: HashMap<WindowId, crate::layout::animation::RectAnimation>,
    motion: crate::config::AnimationsConfig,
    animation_wake: Option<Arc<tokio::sync::Notify>>,
    /// The focused monitor's active workspace as the last layout pass saw it: the main loop's
    /// workspace watch is woken (see `note_focused_workspace`) when this changes, instead of
    /// the loop looking every 33 ms.
    last_noted_workspace: Option<(OutputId, i32)>,
    frame_in_progress: bool,
    /// True while `apply_layout_for_monitor` is committing a SetWindowPos batch.  A size
    /// change reported meanwhile is wiri's own, not the window's: the self-resize
    /// reconciliation must not adopt it (niri only reads the size a *client* committed,
    /// `scrolling.rs:1287-1300`).
    applying_batch: bool,
    transitions: transitions::Transitions,
    gesture_output: Option<OutputId>,
    gesture_workspace_offset: Option<(OutputId, f64)>,
    /// wiri `unified-grid` rule 5: the state the last chordable vertical arrow started
    /// from, so a merged chord continues from there. `None` with the mode off.
    grid_chord: Option<unified_grid::GridAnchor>,
    /// The next grid action continues from `grid_chord` (set by the chorded dispatch).
    grid_chorded: bool,
    // ---- Item 3: sticky windows (visible on all workspaces) ----
    /// Windows marked sticky by the user; they float above all workspaces and
    /// are never hidden during workspace switches.
    sticky_windows: HashSet<WindowId>,
    /// Names reconciled this session; runtime names belong to workspace objects.
    configured_workspace_names: HashSet<String>,
    /// Counter tracking how many Win32 calls were actually issued (for testing).
    #[cfg(test)]
    pub win32_call_count: u32,
}

impl TilingEngine {
    pub fn new(config: LayoutConfig) -> Self {
        Self {
            monitors: MonitorSet::new(),
            config,
            config_per_monitor: HashMap::new(),
            config_per_workspace: HashMap::new(),
            tiled_windows: HashMap::new(),
            fullscreen_windows: HashSet::new(),
            floating_windows: HashSet::new(),
            float_homes: HashMap::new(),
            scratchpad: HashMap::new(),
            native_moves: HashMap::new(),
            float_memory: HashMap::new(),
            float_seq: 0,
            minimized: HashMap::new(),
            edge_states: HashMap::new(),
            edge_minimums: HashMap::new(),
            held_sources: HashMap::new(),
            window_sizing: HashMap::new(),
            saved_styles: HashMap::new(),
            saved_ex_styles: HashMap::new(),
            window_rules: Vec::new(),
            startup_rules: startup_rules::StartupRules::new(std::time::Instant::now()),
            rule_flags: rules::RuleFlags::default(),
            rule_state: HashMap::new(),
            rule_limits: HashMap::new(),
            rule_heights: HashMap::new(),
            opacity_overridden: HashSet::new(),
            focus_layer: None,
            unfocused_opens: HashMap::new(),
            output_names: HashMap::new(),
            output_identities: Vec::new(),
            maximized_edges: HashSet::new(),
            app_fullscreen: HashSet::new(),
            tab_sizing_styles: HashMap::new(),
            slot_forced: HashSet::new(),
            unzoom_pending: HashMap::new(),
            restore_to_floating: HashMap::new(),
            fullscreen_since: HashMap::new(),
            fullscreen_left_at: HashMap::new(),
            full_config: None,
            runtime_reservations: crate::config::Edges::default(),
            recent: recent::RecentState::default(),
            animation: crate::layout::AnimationManager::disabled(),
            overview: None,
            overview_camera: overview::OverviewCamera::default(),
            failed_position: HashMap::new(),
            last_activated: None,
            os_foreground: None,
            live_focus_notice: parking_lot::Mutex::new(None),
            converged_broadcast: None,
            activation_suppressed: false,
            focus_timestamps: HashMap::new(),
            focus_epoch: std::time::Instant::now(),
            last_focus_stamp: std::time::Duration::ZERO,
            layout_request_tx: None,
            applied_state: HashMap::new(),
            decor: None,
            original_bounds: HashMap::new(),
            window_min_widths: HashMap::new(),
            min_width_queries: HashMap::new(),
            native_bounds_cache: HashMap::new(),
            native_bounds_generation: 0,
            unplugged: HashMap::new(),
            hide_method: crate::backend::cloak::HideMethod::Hide,
            hidden_since: HashMap::new(),
            shut_down: false,
            always_on_top: HashSet::new(),
            auto_tile_threshold: None,
            auto_tile_zoom: None,
            urgent_windows: HashSet::new(),
            native_clips: Default::default(),
            shadow_applied: HashSet::new(),
            blur_applied: HashSet::new(),
            thumbnail_overview: None,
            resize_mode: false,
            animating_rects: HashMap::new(),
            motion: Default::default(),
            animation_wake: None,
            last_noted_workspace: None,
            frame_in_progress: false,
            applying_batch: false,
            transitions: Default::default(),
            gesture_output: None,
            gesture_workspace_offset: None,
            grid_chord: None,
            grid_chorded: false,
            sticky_windows: HashSet::new(),
            focus_history: focus_actions::FocusHistory::default(),
            foreground_observations: foreground::ForegroundReducer::default(),
            pending_previous: None,
            configured_workspace_names: HashSet::new(),
            #[cfg(test)]
            win32_call_count: 0,
        }
    }

    /// Toggle interactive resize mode.  Returns the new state.
    pub fn toggle_resize_mode(&mut self) -> bool {
        self.resize_mode = !self.resize_mode;
        if self.resize_mode {
            info!("Resize mode ON — arrow keys grow/shrink the focused tile (Esc to exit)");
        } else {
            info!("Resize mode OFF");
        }
        self.resize_mode
    }

    /// Force exit of resize mode (used by Escape handler and shutdown).
    pub fn exit_resize_mode(&mut self) {
        if self.resize_mode {
            self.resize_mode = false;
            info!("Resize mode OFF");
        }
    }

    /// Whether interactive resize mode is currently engaged.
    pub fn is_resize_mode(&self) -> bool {
        self.resize_mode
    }

    // =========================================================================
    // Item 3 — Sticky windows (visible on all workspaces)
    // =========================================================================

    /// Query whether `wid` is currently sticky.
    pub fn is_sticky(&self, wid: WindowId) -> bool {
        self.sticky_windows.contains(&wid)
    }

    /// Toggle the sticky flag on the currently focused window.
    ///
    /// When a window becomes sticky it is kept visible across all workspace
    /// switches.  `show_window(true)` is called immediately so the window
    /// remains on-screen even if the calling code switches workspaces next.
    /// When a window loses its sticky flag it simply falls back to normal
    /// tiled/floating behaviour; no additional `show_window` call is made
    /// because the next layout pass will reconcile visibility.
    pub fn toggle_sticky(&mut self, backend: &BackendHandle) {
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };
        let wid = match self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
        {
            Some(w) => w,
            None => return,
        };
        if self.sticky_windows.contains(&wid) {
            self.sticky_windows.remove(&wid);
            info!("Window {} is no longer sticky", wid);
        } else {
            self.sticky_windows.insert(wid);
            info!("Window {} marked sticky", wid);
            // Ensure the window is visible immediately.
            let _ = backend.show_window(wid.as_isize(), true);
        }
    }

    // =========================================================================
    // Item 4 — Workspace renaming
    // =========================================================================

    /// Set the focused monitor's active workspace layout mode.
    ///
    /// Accepted modes are `scrolling`, `bstack`/`bottom-stack`, and `spiral`.
    /// Returns an error instead of silently falling back when the mode is
    /// unknown, so IPC and hotkeys can surface misconfigured bindings clearly.
    pub fn set_workspace_layout(&mut self, mode: &str) -> Result<(), String> {
        let layout_mode = match mode.trim().to_lowercase().as_str() {
            "scrolling" | "scroll" | "default" => WorkspaceLayout::Scrolling,
            "bstack" | "bottom-stack" | "bottomstack" => WorkspaceLayout::BStack,
            "spiral" => WorkspaceLayout::Spiral,
            other => {
                return Err(format!(
                    "unknown workspace layout {:?}; expected scrolling, bstack, or spiral",
                    other
                ));
            }
        };

        let focused_output = self
            .monitors
            .focused_id()
            .ok_or_else(|| "no focused monitor".to_string())?;
        let monitor = self
            .monitors
            .get_mut(&focused_output)
            .ok_or_else(|| format!("monitor {:?} not found", focused_output))?;
        let workspace_id = monitor.active_workspace_id();
        let workspace = monitor
            .workspace_mut()
            .ok_or_else(|| format!("workspace {} does not exist", workspace_id))?;

        workspace.layout_mode = layout_mode;
        info!(
            "Workspace {} on monitor {} layout set to {:?}",
            workspace_id, focused_output, layout_mode
        );
        Ok(())
    }

    /// Install a [`crate::overlay::ThumbnailOverviewSink`] to enable
    /// DWM-thumbnail-based overview rendering (niri-parity).  When a
    /// sink is installed:
    ///
    /// 1. `enter_overview` calls `sink.enter()` and registers a thumbnail
    ///    for every visible tile across every workspace on the focused
    ///    monitor.
    /// 2. The overview branch of `apply_layout_for_monitor` routes each
    ///    tile's computed rect to `sink.update_thumbnail(window_id, rect)`
    ///    instead of physically resizing the source HWND via
    ///    `SetWindowPos`.
    /// 3. `exit_overview` calls `sink.exit()` which unregisters every
    ///    handle and destroys the host window.
    ///
    /// Without a sink installed (the default, e.g. in unit tests), the
    /// engine falls back to the legacy behaviour of resizing live
    /// HWNDs.  Call this from `main.rs` after constructing the
    /// `TilingEngine` to opt into thumbnails.
    pub fn install_thumbnail_overview(
        &mut self,
        sink: std::sync::Arc<dyn crate::overlay::ThumbnailOverviewSink>,
    ) {
        self.thumbnail_overview = Some(sink);
    }

    /// Whether a DWM-thumbnail overview sink is currently installed.
    /// Useful for IPC diagnostics + the unit-test fallback assertion.
    pub fn has_thumbnail_overview(&self) -> bool {
        self.thumbnail_overview.is_some()
    }

    /// Install a `LayoutRequest` channel sender. Once set, the engine can dispatch
    /// backend ops (PositionWindow, ActivateWindow, ShowWindow, …) over the channel
    /// instead of calling `BackendApi` directly. The receiver side typically lives
    /// on a backend drainer task started by `main`.
    pub fn set_layout_request_channel(
        &mut self,
        tx: tokio::sync::mpsc::UnboundedSender<crate::backend::LayoutRequest>,
    ) {
        self.layout_request_tx = Some(tx);
    }

    /// Send a `LayoutRequest` over the channel if one is installed.
    /// Returns true if dispatched, false if no channel is set or send failed.
    pub fn dispatch_request(&self, req: crate::backend::LayoutRequest) -> bool {
        match &self.layout_request_tx {
            Some(tx) => tx.send(req).is_ok(),
            None => false,
        }
    }

    /// How the windows of inactive workspaces are hidden: `SW_HIDE` (they leave the taskbar
    /// and Alt+Tab) or shell cloaking (they stay).  With cloaking, a window of another
    /// workspace that takes the OS focus (Alt+Tab, a taskbar click) brings its workspace
    /// along instead of being ignored.
    pub fn set_hide_method(&mut self, method: crate::backend::cloak::HideMethod) {
        self.hide_method = method;
    }

    pub fn register_monitor(&mut self, output_id: OutputId, bounds: Rect, work_area: Rect) {
        self.register_monitor_with_scale(output_id, bounds, work_area, 1.0);
    }

    pub fn register_monitor_with_scale(
        &mut self,
        output_id: OutputId,
        bounds: Rect,
        work_area: Rect,
        scale_factor: f64,
    ) {
        info!(
            "Registering monitor {} scale={:.1} bounds {:?}",
            output_id, scale_factor, bounds
        );
        let monitor = Monitor::with_scale(output_id, bounds, work_area, scale_factor);
        self.monitors.insert(output_id, monitor);
        // Auto-focus the first registered monitor.
        if self.monitors.focused_id().is_none() {
            self.monitors.set_focused(output_id);
        }
        // A monitor that was unplugged gets its windows back; a monitor that went when
        // there was none to take its windows hands them to this one.
        if let Some(kept) = self.unplugged.remove(&output_id) {
            self.take_back_workspaces(kept, output_id);
        }
        self.adopt_homeless_workspaces(output_id);
        // The workspaces the config names exist on every monitor.
        self.ensure_named_workspaces();
        self.refresh_named_config();
    }

    pub fn sync_monitor_with_scale(
        &mut self,
        output_id: OutputId,
        bounds: Rect,
        work_area: Rect,
        scale_factor: f64,
    ) {
        if let Some(monitor) = self.monitors.get_mut(&output_id) {
            if monitor.bounds != bounds
                || monitor.work_area != work_area
                || (monitor.scale_factor - scale_factor).abs() > 1e-6
            {
                info!(
                    "Updating monitor {} scale={:.1} bounds {:?}",
                    output_id, scale_factor, bounds
                );
                monitor.bounds = bounds;
                monitor.work_area = work_area;
                monitor.scale_factor = scale_factor;
                self.refresh_layout_views();
            }
        } else {
            self.register_monitor_with_scale(output_id, bounds, work_area, scale_factor);
        }
    }

    /// A monitor went away (unplugged, switched off, disabled in the config).  Its windows
    /// stay: its workspaces move to a monitor that is left (the focused one), below the ones
    /// it has, and come back when the monitor does.  Workspaces with nothing in them are
    /// dropped; a named one joins the workspace of that name on the host.
    pub fn unregister_monitor(&mut self, output_id: &OutputId) {
        info!("Unregistering monitor {}", output_id);
        // MonitorSet.remove() already clears focused if this was the focused id.
        let Some(gone) = self.monitors.remove(output_id) else {
            return;
        };
        if self.monitors.focused_id().is_none() {
            // Re-focus the next available monitor (first in insertion order).
            let next_id = self.monitors.keys().next().copied();
            if let Some(next_id) = next_id {
                self.monitors.set_focused(next_id);
            }
        }
        let host = self.monitors.focused_id();
        self.overview_camera.secondary_browse.remove(output_id);
        if self.overview_camera.output == Some(*output_id) {
            if let Some(next) = host {
                self.overview_camera.secondary_browse.remove(&next);
                self.overview_camera.output = Some(next);
                self.overview_camera.render_index =
                    self.overview_camera_target(next).unwrap_or(0.0);
                self.overview_camera.pan = None;
                self.overview_camera.browsing = None;
                self.overview_camera.browse_x = 0;
            } else {
                if let Some(sink) = &self.thumbnail_overview {
                    sink.exit();
                }
                self.overview = None;
                self.overview_camera = Default::default();
                crate::a11y::announce_overview(false);
            }
        }
        let mut kept = UnpluggedMonitor {
            monitor: gone,
            host: None,
            moved: Vec::new(),
            floats: HashMap::new(),
            minimized: HashMap::new(),
        };
        match host {
            Some(host) => {
                self.move_workspaces_to(&mut kept, host);
                self.rebind_unplugged_host(*output_id, host);
            }
            None => tracing::warn!(
                "Monitor {} went and no monitor is left: its windows wait for the next one",
                output_id
            ),
        }
        self.unplugged.insert(*output_id, kept);
        self.refresh_named_config();
    }

    /// A host went away too. Earlier unplug records must follow the live copy of
    /// their workspace to the new host, or reconnecting their monitor would recreate
    /// the same IPC identity/name that still exists on the new host.
    fn rebind_unplugged_host(&mut self, old_host: OutputId, new_host: OutputId) {
        let live: Vec<(u64, i32)> = self
            .monitors
            .get(&new_host)
            .map(|monitor| {
                monitor
                    .workspace_ids()
                    .into_iter()
                    .filter_map(|id| {
                        monitor
                            .workspaces
                            .get(&id)
                            .map(|workspace| (workspace.ipc_id, id))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (gone, kept) in self.unplugged.iter_mut() {
            if *gone == old_host || kept.host != Some(old_host) {
                continue;
            }
            kept.host = Some(new_host);
            let mut remap = HashMap::new();
            let previous = std::mem::take(&mut kept.moved);
            for (from, to) in previous {
                let Some(ipc_id) = kept
                    .monitor
                    .workspaces
                    .get(&from)
                    .map(|workspace| workspace.ipc_id)
                else {
                    continue;
                };
                if let Some((_, new_key)) = live.iter().find(|(id, _)| *id == ipc_id) {
                    remap.insert(to, *new_key);
                    kept.moved.push((from, *new_key));
                }
            }
            for window in kept.floats.keys() {
                if let Some(home) = self.float_homes.get_mut(window) {
                    if home.output == new_host {
                        if let Some(new_key) = remap.get(&home.workspace) {
                            home.workspace = *new_key;
                        }
                    }
                }
            }
            for window in kept.minimized.keys() {
                if let Some(minimized) = self.minimized.get_mut(window) {
                    if minimized.output == new_host {
                        if let Some(new_key) = remap.get(&minimized.workspace) {
                            minimized.workspace = *new_key;
                        }
                    }
                }
            }
        }
    }

    /// Move what an unplugged monitor held to `host`: every workspace with a window, a
    /// floating or a minimized window in it. Globally named workspaces move as objects too;
    /// every migrated object retains its IPC identity and precedes the host's trailing empty
    /// workspace, in its original order.
    fn move_workspaces_to(&mut self, kept: &mut UnpluggedMonitor, host: OutputId) {
        let gone = kept.monitor.output_id;
        let Some(target) = self.monitors.get_mut(&host) else {
            return;
        };
        let host_work = target.work_area;
        let inherited_pin = kept.monitor.migrate_pins_to(target);
        kept.host = Some(host);
        for from in kept.monitor.workspace_ids() {
            let floats: Vec<(WindowId, Rect)> = self
                .float_homes
                .iter()
                .filter(|(_, home)| home.output == gone && home.workspace == from)
                .map(|(window, home)| (*window, home.rect))
                .collect();
            let minimized: Vec<WindowId> = self
                .minimized
                .iter()
                .filter(|(_, m)| m.output == gone && m.workspace == from)
                .map(|(window, _)| *window)
                .collect();
            let Some(workspace) = kept.monitor.workspaces.get(&from) else {
                continue;
            };
            if workspace.name.is_none()
                && workspace.columns.is_empty()
                && floats.is_empty()
                && minimized.is_empty()
            {
                continue;
            }
            let Some(target) = self.monitors.get(&host) else {
                return;
            };
            let ids = target.workspace_ids();
            let trailing = ids.last().filter(|id| {
                target
                    .workspaces
                    .get(id)
                    .is_some_and(|ws| ws.columns.is_empty() && ws.name.is_none())
                    && !self
                        .float_homes
                        .values()
                        .any(|home| home.output == host && home.workspace == **id)
                    && !self
                        .minimized
                        .values()
                        .any(|home| home.output == host && home.workspace == **id)
            });
            let position = ids.len().saturating_sub(usize::from(trailing.is_some()));
            let target = self.monitors.get_mut(&host).expect("available host");
            let to = target.next_workspace_id();
            target.insert_workspace(to, workspace.clone());
            target.move_workspace_to_position(to, position);
            kept.moved.push((from, to));
            for (window, rect) in floats {
                if let Some(home) = self.float_homes.get_mut(&window) {
                    home.output = host;
                    home.workspace = to;
                    home.rect = Self::fit_rect_into(home.rect, host_work);
                }
                kept.floats.insert(window, (from, rect));
            }
            for window in minimized {
                if let Some(m) = self.minimized.get_mut(&window) {
                    m.output = host;
                    m.workspace = to;
                }
                kept.minimized.insert(window, from);
            }
        }
        // A float or a minimized window whose workspace is not on the monitor any more still
        // has to live somewhere: on the host's active workspace.
        let active = self.monitors.get(&host).map_or(0, |m| m.active_workspace);
        for home in self.float_homes.values_mut().filter(|h| h.output == gone) {
            home.output = host;
            home.workspace = active;
            home.rect = Self::fit_rect_into(home.rect, host_work);
        }
        for m in self.minimized.values_mut().filter(|m| m.output == gone) {
            m.output = host;
            m.workspace = active;
        }
        self.maintain_empty_workspace(host);
        if inherited_pin {
            self.refresh_maximized_widths(host);
            self.reveal_focused_column(host);
        }
    }

    /// The monitor `output` is plugged in again: the windows of its workspaces that are still
    /// where they were put on the host (not closed, not moved by the user meanwhile) go back
    /// into the columns they came from, and so do the floating and minimized ones.
    fn take_back_workspaces(&mut self, kept: UnpluggedMonitor, output: OutputId) {
        let UnpluggedMonitor {
            monitor: mut old,
            host,
            moved,
            floats,
            minimized,
        } = kept;
        let Some((bounds, work_area, scale_factor)) = self
            .monitors
            .get(&output)
            .map(|m| (m.bounds, m.work_area, m.scale_factor))
        else {
            return;
        };

        let workspaces: HashMap<i32, crate::layout::Workspace> = match host {
            // It went when no monitor was left to take its windows: nothing moved.
            None => old.workspaces.clone(),
            Some(host) => {
                let mut restored = HashMap::new();
                for (from, to) in &moved {
                    let Some(old_ws) = old.workspaces.get(from) else {
                        continue;
                    };
                    // The migrated workspace is one live object, not a second copy
                    // of its name/identity. Bring its current contents back, including
                    // windows opened and metadata edited while this output was away.
                    let same_object = self
                        .monitors
                        .get(&host)
                        .and_then(|monitor| monitor.workspaces.get(to))
                        .is_some_and(|workspace| workspace.ipc_id == old_ws.ipc_id);
                    if same_object {
                        if let Some(monitor) = self.monitors.get_mut(&host) {
                            if let Some(mut workspace) = monitor.remove_workspace(*to) {
                                for tile in workspace
                                    .columns
                                    .iter_mut()
                                    .flat_map(|column| &mut column.tiles)
                                {
                                    tile.cached_bounds = Rect::default();
                                    monitor.focus_ring.remove(tile.window_id);
                                }
                                restored.insert(*from, workspace);
                            }
                        }
                        continue;
                    }
                    let mut columns = Vec::new();
                    for col in &old_ws.columns {
                        let mut back = col.clone();
                        back.tiles.clear();
                        for tile in &col.tiles {
                            let still_there = self
                                .monitors
                                .get(&host)
                                .and_then(|m| m.workspaces.get(to))
                                .map_or(false, |ws| {
                                    ws.find_window_column(tile.window_id).is_some()
                                });
                            if !still_there {
                                continue;
                            }
                            if let Some(host_monitor) = self.monitors.get_mut(&host) {
                                host_monitor.remove_window(tile.window_id);
                            }
                            let mut tile = tile.clone();
                            tile.cached_bounds = Rect::default();
                            back.tiles.push(tile);
                        }
                        if !back.tiles.is_empty() {
                            back.clamp_active_tab();
                            columns.push(back);
                        }
                    }
                    let mut workspace = old_ws.clone();
                    workspace.columns = columns;
                    restored.insert(*from, workspace);
                }
                // The floating and minimized windows that are still on the workspace they
                // were moved to go back as well, to where they floated.
                let to_of = |from: &i32| moved.iter().find(|(f, _)| f == from).map(|(_, t)| *t);
                for (window, (from, rect)) in &floats {
                    if let (Some(to), Some(home)) = (to_of(from), self.float_homes.get_mut(window))
                    {
                        if home.output == host && home.workspace == to {
                            home.output = output;
                            home.workspace = *from;
                            home.rect = Self::fit_rect_into(*rect, work_area);
                        }
                    }
                }
                for (window, from) in &minimized {
                    if let (Some(to), Some(m)) = (to_of(from), self.minimized.get_mut(window)) {
                        if m.output == host && m.workspace == to {
                            m.output = output;
                            m.workspace = *from;
                        }
                    }
                }
                // Floating/minimized windows admitted to a migrated object after
                // unplug also belong to that object when it returns.
                for (from, to) in &moved {
                    if !restored.contains_key(from) {
                        continue;
                    }
                    for home in self
                        .float_homes
                        .values_mut()
                        .filter(|home| home.output == host && home.workspace == *to)
                    {
                        home.output = output;
                        home.workspace = *from;
                        home.rect = Self::fit_rect_into(home.rect, work_area);
                    }
                    for home in self
                        .minimized
                        .values_mut()
                        .filter(|home| home.output == host && home.workspace == *to)
                    {
                        home.output = output;
                        home.workspace = *from;
                    }
                }
                restored
            }
        };

        old.bounds = bounds;
        old.work_area = work_area;
        old.scale_factor = scale_factor;
        old.workspaces = workspaces;
        if old.workspaces.is_empty() {
            old.workspaces.insert(0, crate::layout::Workspace::new());
        }
        if !old.workspaces.contains_key(&old.active_workspace) {
            old.active_workspace = old.workspace_ids().first().copied().unwrap_or(0);
        }
        old.previous_workspace = old
            .previous_workspace
            .filter(|id| old.workspaces.contains_key(id));
        // The window that had the focus may not have come back.
        let focus = {
            let workspace = old.workspace();
            let kept_focus = old.focus_window.and_then(|window| {
                workspace
                    .and_then(|ws| ws.find_window_column(window))
                    .map(|column| (window, column))
            });
            kept_focus.or_else(|| {
                workspace
                    .and_then(|ws| ws.columns.first())
                    .and_then(|column| column.tiles.first())
                    .map(|tile| (tile.window_id, 0))
            })
        };
        if !old
            .focus_window
            .is_some_and(|id| old.pin_index(id).is_some())
        {
            old.focus_window = focus
                .map(|(window, _)| window)
                .or_else(|| old.pin_focus(0))
                .or_else(|| old.pin_focus(1));
            old.focus_column = focus.map(|(_, column)| column);
        }
        self.monitors.insert(output, old);
        self.maintain_empty_workspace(output);
        if let Some(host) = host {
            self.maintain_empty_workspace(host);
        }
        self.sync_min_widths();
    }

    /// A monitor that went when no monitor was left (so its windows had nowhere to go) hands
    /// them to the monitor `host` that has just appeared.
    fn adopt_homeless_workspaces(&mut self, host: OutputId) {
        let homeless: Vec<OutputId> = self
            .unplugged
            .iter()
            .filter(|(id, kept)| kept.host.is_none() && **id != host)
            .map(|(id, _)| *id)
            .collect();
        for gone in &homeless {
            if let Some(mut kept) = self.unplugged.remove(gone) {
                self.move_workspaces_to(&mut kept, host);
                self.unplugged.insert(*gone, kept);
            }
        }
        // Records that were hosted by any of the just-adopted monitors follow the
        // live copies to the new host as well.
        for gone in homeless {
            self.rebind_unplugged_host(gone, host);
        }
    }

    pub fn add_window(&mut self, window: WindowInfo, backend: &BackendHandle) {
        self.add_window_with_target(window, AddWindowTarget::Auto, backend, false);
    }

    /// Variant of `add_window` for windows discovered during the initial startup scan.
    /// Sets `at_startup = true` in the `MatcherContext` so window rules can distinguish
    /// startup-time placement from runtime window creation.
    pub fn add_window_at_startup(&mut self, window: WindowInfo, backend: &BackendHandle) {
        self.add_window_with_target(window, AddWindowTarget::Auto, backend, true);
    }

    pub fn add_window_with_target(
        &mut self,
        window: WindowInfo,
        target: AddWindowTarget,
        backend: &BackendHandle,
        at_startup: bool,
    ) {
        self.add_window_with_native_seed(window, target, backend, at_startup, None);
    }

    /// The application is sampled before taking the engine lock, so native
    /// fixed-height policy and the first allocation see the same coherent value.
    pub fn add_window_with_native_bounds(
        &mut self,
        window: WindowInfo,
        backend: &BackendHandle,
        at_startup: bool,
        seed: Option<crate::backend::NativeBoundsSample>,
    ) {
        self.add_window_with_native_seed(window, AddWindowTarget::Auto, backend, at_startup, seed);
    }

    fn add_window_with_native_seed(
        &mut self,
        window: WindowInfo,
        target: AddWindowTarget,
        backend: &BackendHandle,
        at_startup: bool,
        seed: Option<crate::backend::NativeBoundsSample>,
    ) {
        let window_id = WindowId::new(window.hwnd);
        let hwnd = window.hwnd; // Capture before move
        let opened_frame = window.bounds;

        // A window is managed once.  Two events (created, shown, foreground) and the
        // reconcile pass can all find the same new window at the same moment; a second
        // tile for it would be positioned over the first on every pass and would
        // outlive the window's float / close / move (those remove one tile only).
        if self.tiled_windows.contains_key(&window_id) {
            debug!("add_window: {:?} is already managed", window_id);
            return;
        }
        self.native_bounds_generation = self.native_bounds_generation.wrapping_add(1);
        self.native_bounds_cache.insert(
            window_id,
            native_bounds::NativeBoundsCache::new(
                self.native_bounds_generation,
                seed,
                std::time::Instant::now(),
            ),
        );

        // Capture original bounds (first registration only) so we can restore on quit.
        // A window that an earlier wiri run moved and left behind (it was killed, or crashed)
        // is not where it was: that run recorded where it first saw the window (hidden.json),
        // and the record is what counts.
        if !self.original_bounds.contains_key(&window_id) {
            let original = crate::backend::hidden::record_original(
                window.hwnd,
                window.process_id,
                &window.class_name,
                window.bounds,
            );
            self.original_bounds.insert(window_id, original);
        }

        // The facts the rules look at, asked once: the process (its file name) and, when some
        // rule has an `app-id`, the AppUserModelID of the window.
        let process_name: Option<String> = backend.process_name_for_pid(window.process_id);
        let aumid: Option<String> = if self.rule_flags.aumid {
            backend.aumid_for_window(hwnd)
        } else {
            None
        };
        let mut rules = self.resolve_rules_for_open(
            &window,
            process_name.as_deref(),
            aumid.as_deref(),
            at_startup,
        );
        let auto_float = crate::window::should_auto_float(&crate::window::gather_skip_facts(
            windows::Win32::Foundation::HWND(hwnd as *mut std::ffi::c_void),
        )) && rules.open_floating != Some(false);
        let effective = self
            .native_limits(window_id)
            .merge(rules::RuleLimits::of(&rules));
        rules.float =
            native_bounds::open_floating(effective, rules.open_floating, rules.float || auto_float);
        self.rule_state.insert(
            window_id,
            rules::RuleState {
                process_name,
                aumid,
                resolved: rules.clone(),
            },
        );

        // Where it opens: `open-on-output`, `open-on-workspace` / `open-in-workspace`.  A caller
        // that names the target has chosen; the rules only place a window that comes in the
        // normal way.
        let (mut rule_output, mut rule_workspace) = match &target {
            AddWindowTarget::Auto => self.rule_placement(&window, &rules),
            AddWindowTarget::Output(output) => (*output, None),
            AddWindowTarget::Workspace {
                output,
                workspace_id,
            }
            | AddWindowTarget::Column {
                output,
                workspace_id,
                ..
            } => (*output, Some(*workspace_id)),
            AddWindowTarget::NextTo(other) => self
                .locate_window(*other)
                .map(|(output, workspace, _)| (output, Some(workspace)))
                .unwrap_or_else(|| (self.get_target_output(&window), None)),
        };
        // Quit restores the original HWND location. A surviving scratchpad window
        // may have last floated on another display, even if admitted after startup.
        let saved = scratchpad::Member::read(window_id);
        if saved.is_some() {
            // Remembered user placement supersedes one-time sizing rules. Applying
            // either here would retile the member and erase its scratchpad marker.
            rules.open_fullscreen = None;
            rules.open_maximized_to_edges = None;
        }
        let dialog_owner = auto_float
            .then(|| WindowId::new(root_owner_of(hwnd)))
            .filter(|id| id.as_isize() != hwnd);
        if matches!(target, AddWindowTarget::Auto)
            && rules.open_on_output.is_none()
            && rules.open_on_workspace.is_none()
            && rules.open_in_workspace.is_none()
        {
            if let Some(output) = saved.and_then(|member| {
                self.monitors.iter().find_map(|(id, monitor)| {
                    monitor
                        .bounds
                        .contains_point(member.rect.center())
                        .then_some(*id)
                })
            }) {
                rule_output = output;
                rule_workspace = None;
            } else if let Some((output, workspace)) = dialog_owner.and_then(|id| {
                self.float_location(id)
                    .or_else(|| self.locate_window(id).map(|(o, w, _)| (o, w)))
            }) {
                rule_output = output;
                rule_workspace = Some(workspace);
            }
        }
        let mut focus_before = self.focus_before(rule_output);
        // A window Windows itself made the foreground window is wiri's valid activation token.
        focus_before.given_foreground = backend.foreground_window() == hwnd;
        crate::input::rule_scroll::update(window_id, rules.policy.scroll_factor);
        self.remember_open_rules(window_id, rule_output, rule_workspace, &window, &rules);

        if rules.float || saved.is_some() {
            // A floating window belongs to a workspace like any other: the active one
            // of the monitor it opens on, unless the rules name another.
            let output_id = rule_output;
            let workspace = rule_workspace.unwrap_or_else(|| {
                self.monitors
                    .get(&output_id)
                    .map_or(0, |m| m.active_workspace)
            });
            let mut rect = self.open_float_rect(window_id, output_id, &window, &rules, at_startup);
            if !at_startup && rules.policy.default_floating_position.is_none() {
                if let Some(owner) = dialog_owner.and_then(Self::live_window_rect) {
                    rect.loc.x = owner.loc.x + (owner.size.w as i32 - rect.size.w as i32) / 2;
                    rect.loc.y = owner.loc.y + (owner.size.h as i32 - rect.size.h as i32) / 2;
                    if let Some(monitor) = self.monitors.get(&output_id) {
                        rect = native_bounds::fit_float_rect(
                            rect,
                            monitor.work_area,
                            self.effective_window_limits(window_id),
                        );
                    }
                }
            }
            self.register_float(window_id, output_id, workspace, rect);
            if let Some(member) = saved {
                self.scratchpad.insert(window_id, member.state);
                self.place_float(window_id, member.rect, backend);
            } else if !at_startup {
                // Centred, at the size the rules ask for: the window goes there.
                let _ = backend.set_window_position(
                    hwnd,
                    rect,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
            self.tiled_windows.insert(window_id, window);
            info!("Window {:?} started as floating (rule)", window_id);
            self.act_on_open_rules(window_id, &rules, focus_before, at_startup, backend);
            return;
        }

        match target {
            AddWindowTarget::Auto => {
                let output_id = rule_output;

                // The width of the column: what the rules ask for, else the destination
                // workspace's configured fixed width.
                let width_hint = self.new_tile_width(output_id, rule_workspace, &window, &rules);
                if self.place_new_tile(window_id, output_id, rule_workspace, width_hint) {
                    self.tiled_windows.insert(window_id, window);
                }
                self.strip_frame_for_tiling(hwnd);
                self.apply_shadow_for_window(hwnd);
                // The opacity of the rule is given by the layout pass (see `wanted_alpha`).
                if rules.blur {
                    // niri-parity: apply DWM blur backdrop once per HWND.
                    self.apply_window_blur(hwnd, true);
                }
            }

            AddWindowTarget::Output(oid) => {
                // Route to the active workspace of the given monitor, falling back to
                // Auto if the monitor is unavailable. Resolve widths on the actual output.
                let output_id = if self.monitors.get(&oid).is_some() {
                    oid
                } else {
                    self.get_target_output(&window)
                };
                let cfg = self.active_workspace_config(output_id);
                let width_hint = if cfg.column_width_mode == ColumnWidthMode::Fixed {
                    Some(cfg.column_width)
                } else {
                    None
                };
                if let Some(monitor) = self.monitors.get_mut(&output_id) {
                    monitor.add_window_with_width(window_id, width_hint);
                    self.tiled_windows.insert(window_id, window);
                }
                self.strip_frame_for_tiling(hwnd);
                self.apply_shadow_for_window(hwnd);
                if let Some(o) = rules.opacity {
                    // Explicit opacity override from a window-rule.
                    // `Some(0.0)` is honoured as fully transparent.
                    self.apply_window_opacity(window_id.as_isize(), o);
                }
                if rules.blur {
                    self.apply_window_blur(hwnd, true);
                }
            }

            AddWindowTarget::Workspace {
                output: oid,
                workspace_id,
            } => {
                // Resolve the destination config before mutably borrowing its monitor.
                let cfg = self.effective_config_for_workspace(oid, workspace_id);
                let width_hint = if cfg.column_width_mode == ColumnWidthMode::Fixed {
                    Some(cfg.column_width)
                } else {
                    None
                };
                // Ensure workspace exists; switch active workspace to it.
                if let Some(monitor) = self.monitors.get_mut(&oid) {
                    if !monitor.workspaces.contains_key(&workspace_id) {
                        monitor
                            .workspaces
                            .insert(workspace_id, crate::layout::Workspace::new());
                    }
                    // Temporarily switch to the target workspace to add the window.
                    let previous_ws = monitor.active_workspace;
                    monitor.active_workspace = workspace_id;
                    monitor.add_window_with_width(window_id, width_hint);
                    // Restore previous active workspace (the window is parked in target ws).
                    monitor.active_workspace = previous_ws;
                    self.tiled_windows.insert(window_id, window);
                }
                self.strip_frame_for_tiling(hwnd);
                self.apply_shadow_for_window(hwnd);
                if let Some(o) = rules.opacity {
                    // Explicit opacity override from a window-rule.
                    // `Some(0.0)` is honoured as fully transparent.
                    self.apply_window_opacity(window_id.as_isize(), o);
                }
                if rules.blur {
                    self.apply_window_blur(hwnd, true);
                }
            }

            AddWindowTarget::Column {
                output: oid,
                workspace_id,
                column_idx,
            } => {
                if let Some(monitor) = self.monitors.get_mut(&oid) {
                    if !monitor.workspaces.contains_key(&workspace_id) {
                        monitor
                            .workspaces
                            .insert(workspace_id, crate::layout::Workspace::new());
                    }
                    let previous_ws = monitor.active_workspace;
                    monitor.active_workspace = workspace_id;
                    if let Some(workspace) = monitor.workspace_mut() {
                        if column_idx < workspace.columns.len() {
                            // Insert into existing column.
                            workspace.add_window_to_column(column_idx, window_id);
                        } else {
                            // Out of range — append new column.
                            workspace.add_window_to_new_column(window_id);
                        }
                    }
                    // Focus the column.
                    monitor.focus_column = Some(
                        column_idx.min(
                            monitor
                                .workspace()
                                .map(|w| w.columns.len().saturating_sub(1))
                                .unwrap_or(0),
                        ),
                    );
                    monitor.focus_window = Some(window_id);
                    monitor.focus_ring.push(window_id);
                    monitor.active_workspace = previous_ws;
                    self.tiled_windows.insert(window_id, window);
                }
                self.strip_frame_for_tiling(hwnd);
                self.apply_shadow_for_window(hwnd);
                if let Some(o) = rules.opacity {
                    // Explicit opacity override from a window-rule.
                    // `Some(0.0)` is honoured as fully transparent.
                    self.apply_window_opacity(window_id.as_isize(), o);
                }
                if rules.blur {
                    self.apply_window_blur(hwnd, true);
                }
            }

            AddWindowTarget::NextTo(other_wid) => {
                // Find the monitor and column containing `other_wid`.
                let location: Option<(OutputId, i32, usize)> =
                    self.monitors.iter().find_map(|(&oid, monitor)| {
                        monitor.workspaces.iter().find_map(|(&ws_id, ws)| {
                            ws.find_window_column(other_wid)
                                .map(|col_idx| (oid, ws_id, col_idx))
                        })
                    });

                if let Some((oid, ws_id, col_idx)) = location {
                    let cfg = self.effective_config_for_workspace(oid, ws_id);
                    let width_hint = if cfg.column_width_mode == ColumnWidthMode::Fixed {
                        Some(cfg.column_width)
                    } else {
                        None
                    };
                    let insert_col = col_idx + 1;
                    if let Some(monitor) = self.monitors.get_mut(&oid) {
                        let previous_ws = monitor.active_workspace;
                        monitor.active_workspace = ws_id;
                        if let Some(workspace) = monitor.workspace_mut() {
                            // Insert a new column to the right of the found column.
                            let tile = crate::layout::Tile::new(window_id);
                            let mut col = crate::layout::Column::new();
                            col.width = width_hint;
                            col.add_tile(tile);
                            workspace.columns.insert(insert_col, col);
                        }
                        monitor.focus_column = Some(insert_col);
                        monitor.focus_window = Some(window_id);
                        monitor.focus_ring.push(window_id);
                        monitor.active_workspace = previous_ws;
                        self.tiled_windows.insert(window_id, window);
                    }
                } else {
                    // `other_wid` not found — fall back to Auto on first available monitor.
                    let output_id = self.get_target_output(&window);
                    let cfg = self.active_workspace_config(output_id);
                    let width_hint = if cfg.column_width_mode == ColumnWidthMode::Fixed {
                        Some(cfg.column_width)
                    } else {
                        None
                    };
                    if let Some(monitor) = self.monitors.get_mut(&output_id) {
                        monitor.add_window_with_width(window_id, width_hint);
                        self.tiled_windows.insert(window_id, window);
                    }
                }
                self.strip_frame_for_tiling(hwnd);
                self.apply_shadow_for_window(hwnd);
                if let Some(o) = rules.opacity {
                    // Explicit opacity override from a window-rule.
                    // `Some(0.0)` is honoured as fully transparent.
                    self.apply_window_opacity(window_id.as_isize(), o);
                }
                if rules.blur {
                    self.apply_window_blur(hwnd, true);
                }
            }
        }

        self.remember_column_width_spec(
            window_id,
            rules.default_column_width,
            rules.default_width_px,
        );

        // A window known to have a minimum width (it floated, or was added again) gets it on
        // its new tile.
        self.sync_min_widths();

        // Item 7: after adding a window, maintain exactly one trailing empty workspace
        // on the monitor that received the window.
        {
            // Find which monitor now holds this window_id.
            let output_for_maintain: Option<OutputId> =
                self.monitors.iter().find_map(|(&oid, monitor)| {
                    monitor
                        .workspaces
                        .values()
                        .any(|ws| ws.find_window_column(window_id).is_some())
                        .then_some(oid)
                });
            if let Some(oid) = output_for_maintain {
                self.maintain_empty_workspace(oid);
            }
        }

        // A new column inherits the configured display; existing multi-window columns keep
        // theirs. Selecting the new window also makes consume/add into tabbed columns visible.
        self.apply_new_column_policy(window_id);

        // A window that opens maximized or as big as its monitor (it was like that when wiri
        // started, or its application restores that state) is followed like one that does it
        // later.
        self.adopt_app_sizing_at_open(window_id, opened_frame, backend);

        // What the rules ask once the window is in its place: its column as wide as the view,
        // no focus for it, fullscreen.
        self.mark_window_opening(window_id, at_startup);
        self.act_on_open_rules(window_id, &rules, focus_before, at_startup, backend);
    }

    /// Finish the native lifecycle for this HWND. A tile removal already updates
    /// its output, and a floating window only needs its own output refreshed.
    pub fn handle_window_destroyed(
        &mut self,
        window_id: WindowId,
        backend: &BackendHandle,
    ) -> bool {
        let managed = self.tiled_windows.contains_key(&window_id);
        let float_output = self.float_location(window_id).map(|(output, _)| output);
        self.window_destroyed_transition(window_id);
        self.remove_window(window_id, backend);
        if let Some(output) = float_output {
            self.apply_layout_for_monitor(output, backend);
        }
        managed
    }

    pub fn remove_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
        self.held_sources.remove(&window_id);
        self.sticky_windows.remove(&window_id);
        crate::input::low_level_hook::cancel_window_grab(window_id);
        self.native_clips.remove(window_id);
        // Preserve a tabbed column's sizing before deleting its former owner.
        if let Some((output, _, _)) = self.locate_window(window_id) {
            self.sync_tabbed_sizing(output);
        }
        self.native_moves.remove(&window_id);
        self.animating_rects.remove(&window_id);
        self.forget_rule_state(window_id);
        self.forget_native_foreground(window_id);
        self.focus_timestamps.remove(&window_id);
        self.forget_sizing(window_id);
        self.fullscreen_windows.remove(&window_id);
        self.edge_states.remove(&window_id);
        self.edge_minimums.remove(&window_id);
        let minimized = self.minimized.remove(&window_id);
        self.floating_windows.remove(&window_id);
        self.detach_scratchpad(window_id);
        self.float_homes.remove(&window_id);
        self.float_memory.remove(&window_id);
        self.window_sizing.remove(&window_id);
        self.saved_styles.remove(&window_id);
        self.saved_ex_styles.remove(&window_id);
        // Drop the applied-state cache entry so if the window is re-added its
        // state is re-applied from scratch.
        self.applied_state.remove(&window_id);
        // Reset the shadow-applied flag so a re-add applies the configured
        // shadow state once more (the HWND may be reused by the OS).
        self.shadow_applied.remove(&window_id);
        // Drop blur tracking; if the HWND is re-bound by Windows to a brand
        // new logical window, the rule resolver will decide whether to
        // re-apply blur on add.  We don't issue a clearing
        // `DwmEnableBlurBehindWindow(false)` call here because the window
        // is about to be destroyed (and on auto-float, the window will keep
        // its blur — the user expects a floating "frosted glass" effect).
        self.blur_applied.remove(&window_id);
        // A destroyed window needs no "show me again after a crash" record, and there is
        // nothing left to put back.  (Its handle may be given to a new window.)
        self.original_bounds.remove(&window_id);
        self.window_min_widths.remove(&window_id);
        self.min_width_queries.remove(&window_id);
        self.native_bounds_cache.remove(&window_id);
        self.hidden_since.remove(&window_id);
        crate::backend::cloak::forget(window_id.as_isize());
        crate::backend::hidden::forget(window_id.as_isize());

        if self.last_activated == Some(window_id) {
            // The window is gone; make sure the next focus target is activated
            // even if it happens to be the same HWND value later.
            self.last_activated = None;
        }
        if self.os_foreground == Some(window_id) {
            self.os_foreground = None;
        }

        if self.tiled_windows.remove(&window_id).is_some() {
            // Look on every workspace, not just the active one: a window can
            // close while it is parked on an inactive workspace.
            let found_output = self
                .locate_window(window_id)
                .map(|(output_id, _, _)| output_id)
                .or_else(|| self.pin_location(window_id).map(|(output, _)| output));
            if let Some(output_id) = found_output {
                if let Some(monitor) = self.monitors.get_mut(&output_id) {
                    monitor.remove_window(window_id);
                }
                // Item 7: maintain trailing empty workspace
                self.maintain_empty_workspace(output_id);
                // The strip got shorter: bring the survivors (and the newly
                // focused column) back into view instead of leaving them
                // scrolled off to the left.
                self.reveal_focused_column(output_id);
                self.apply_layout_for_monitor(output_id, backend);
            } else if let Some(home) = minimized {
                // A minimized or wallpaper-bound tile is already out of the strip,
                // but its saved slot counted as an occupant until this close.
                self.maintain_empty_workspace(home.output);
            }
        }
        self.recent_window_removed(window_id, backend);
    }

    /// The widest minimum a window may claim: anything above is not a minimum width but
    /// garbage (`WM_GETMINMAXINFO` answers are made by the applications).
    const MAX_MIN_WIDTH_PX: u32 = 16_384;
    /// How long a report that a window of another workspace became the foreground window is
    /// taken for the OS picking a replacement for what wiri just hid.
    const HIDE_GRACE: std::time::Duration = std::time::Duration::from_millis(700);
    /// How often a window is asked for its minimum width in all (it may not answer in time
    /// when it has just been created; it is asked again when it takes the focus).
    const MAX_MIN_WIDTH_QUERIES: u8 = 3;

    /// The window cannot be made narrower than `width` (a visible width in pixels, from
    /// its `WM_GETMINMAXINFO`): its column is at least that wide from now on, and the
    /// columns after it move over instead of lying under it.  0 forgets the limit.
    /// Returns true when the limit changed.  Lays nothing out: call it before the pass that
    /// places a new window, or follow it with one (see [`Self::note_min_width_answer`]).
    pub fn note_window_min_width(&mut self, window_id: WindowId, width: u32) -> bool {
        let width = width.min(Self::MAX_MIN_WIDTH_PX);
        let known = self.window_min_widths.get(&window_id).copied().unwrap_or(0);
        if width == known {
            return false;
        }
        if width == 0 {
            self.window_min_widths.remove(&window_id);
        } else {
            self.window_min_widths.insert(window_id, width);
        }
        // A native width limit changes constraints, not the user's height request.
        self.sync_tile_limits(false);
        true
    }

    /// wiri has hidden `wid`: the layout cache now says it is not visible, and the moment is
    /// remembered.  A foreground report for a window that was hidden a moment ago is the OS
    /// picking a replacement for it, a later one is the user asking for the window (Alt+Tab
    /// or the taskbar, with `hide-method "cloak"`): see `sync_os_foreground`.
    fn note_hidden(&mut self, wid: WindowId) {
        if matches!(self.edge_states.get(&wid), Some(EdgeState::Clipped { .. })) {
            self.edge_states.remove(&wid);
        }
        if self.applied_state.get(&wid).map_or(true, |s| s.visible) {
            self.hidden_since.insert(wid, std::time::Instant::now());
        }
        self.applied_state
            .entry(wid)
            .or_insert_with(AppliedState::unset)
            .visible = false;
    }

    /// Copy what is known of each window onto its tile: the minimum width the window
    /// answered, the size limits and any missing opening-rule height (a tile is made
    /// anew when a window moves to another workspace or stops floating). Existing height
    /// requests survive constraint, appearance and structural refreshes. The minimum width
    /// of a tile is the larger of what the window says and what its rule says; the limits
    /// of a rule are for the window, so the border around it comes on top.
    fn sync_min_widths(&mut self) {
        self.sync_tile_limits(false);
    }

    /// Refresh output-relative limits, filling missing rule heights without replacing
    /// existing requests unless the caller explicitly resets them.
    fn sync_tile_limits(&mut self, reset_heights: bool) {
        let known = &self.window_min_widths;
        let native = &self.native_bounds_cache;
        let limits = &self.rule_limits;
        let heights = &self.rule_heights;
        let global = &self.config;
        let states = &self.rule_state;
        let per_monitor = &self.config_per_monitor;
        let per_workspace = &self.config_per_workspace;
        for (output, monitor) in self.monitors.iter_mut() {
            for workspace in monitor
                .workspaces
                .values_mut()
                .chain(monitor.pins.iter_mut().flatten())
            {
                let cfg = Self::workspace_layout_in(per_workspace, *output, workspace)
                    .or_else(|| per_monitor.get(output))
                    .unwrap_or(global);
                let border = 2 * cfg.border_inset() as u32;
                for column in workspace.columns.iter_mut() {
                    for tile in column.tiles.iter_mut() {
                        let border = states.get(&tile.window_id).map_or(border, |s| {
                            2 * cfg.border_inset_with(&s.resolved.effects.border) as u32
                        });
                        let window_min = known.get(&tile.window_id).copied().unwrap_or(0);
                        let rule = limits.get(&tile.window_id).copied().unwrap_or_default();
                        let mut bounds = native
                            .get(&tile.window_id)
                            .map_or_else(native_bounds::NativeBounds::default, |entry| {
                                entry.bounds
                            });
                        bounds.min_width = bounds.min_width.max(window_min);
                        let effective = bounds.merge(rule);
                        // Both native and rule minima describe the visible window; a tile
                        // also contains wiri's border, which placement subtracts again.
                        tile.min_width = rules::RuleLimits::for_tile(effective.min_width, border);
                        tile.max_width = rules::RuleLimits::for_tile(effective.max_width, border);
                        tile.min_height = rules::RuleLimits::for_tile(effective.min_height, border);
                        tile.max_height = rules::RuleLimits::for_tile(effective.max_height, border);
                        if reset_heights || tile.preferred_height.is_none() {
                            if tile.height_proportion.is_none() && tile.height_preset_idx.is_none()
                            {
                                tile.preferred_height = heights.get(&tile.window_id).copied();
                            }
                        }
                    }
                }
            }
        }
    }

    fn native_limits(&self, window_id: WindowId) -> native_bounds::NativeBounds {
        let mut bounds = self
            .native_bounds_cache
            .get(&window_id)
            .map_or_else(native_bounds::NativeBounds::default, |entry| entry.bounds);
        bounds.min_width = bounds
            .min_width
            .max(self.window_min_widths.get(&window_id).copied().unwrap_or(0));
        bounds
    }

    /// Visible physical bounds shared by tiled and floating consumers.
    fn effective_window_limits(&self, window_id: WindowId) -> rules::RuleLimits {
        self.native_limits(window_id).merge(
            self.rule_limits
                .get(&window_id)
                .copied()
                .unwrap_or_default(),
        )
    }

    pub fn native_bounds_query(
        &mut self,
        window_id: WindowId,
        context: crate::backend::NativeBoundsContext,
        now: std::time::Instant,
    ) -> Option<NativeBoundsQuery> {
        if !self.tiled_windows.contains_key(&window_id) || self.minimized.contains_key(&window_id) {
            return None;
        }
        let entry = self.native_bounds_cache.get_mut(&window_id)?;
        if !entry.matches_context(context) {
            // Placement margins belong to the previous native frame context.
            // Discard them before a failed query in the new context could keep
            // an obsolete compensation alive.
            crate::backend::forget_shadow_margins(window_id.as_isize());
        }
        entry.begin(window_id, context, now)
    }

    /// Oldest due values first, so the bounded reconcile batch cannot starve
    /// later HWNDs. Context validation and application queries happen outside locks.
    pub fn native_bounds_candidates(&self) -> Vec<WindowId> {
        let mut entries: Vec<_> = self
            .native_bounds_cache
            .iter()
            .filter(|(id, _)| {
                self.tiled_windows.contains_key(id) && !self.minimized.contains_key(id)
            })
            .map(|(id, entry)| (entry.next_due, *id))
            .collect();
        entries.sort_by_key(|(due, id)| (*due, id.as_isize()));
        entries.into_iter().map(|(_, id)| id).collect()
    }

    pub fn invalidate_native_bounds(&mut self, window_id: WindowId) {
        if let Some(entry) = self.native_bounds_cache.get_mut(&window_id) {
            entry.invalidate(std::time::Instant::now());
        }
        crate::backend::forget_shadow_margins(window_id.as_isize());
    }

    pub fn invalidate_all_native_bounds(&mut self) {
        let ids: Vec<_> = self.native_bounds_cache.keys().copied().collect();
        for id in ids {
            self.invalidate_native_bounds(id);
        }
    }

    pub fn finish_native_bounds_query(
        &mut self,
        query: NativeBoundsQuery,
        answer: Option<crate::backend::NativeBoundsSample>,
        now: std::time::Instant,
        backend: &BackendHandle,
    ) {
        let changed = self
            .native_bounds_cache
            .get_mut(&query.window_id)
            .and_then(|entry| entry.finish(query, answer, now))
            .unwrap_or(false);
        if !changed {
            return;
        }
        self.sync_tile_limits(false);
        if self.floating_windows.contains(&query.window_id) {
            if let Some(rect) = self.float_rect_of(query.window_id) {
                self.place_float(query.window_id, rect, backend);
            }
        } else if let Some((output, _, _)) = self.locate_window(query.window_id) {
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    /// Should `window_id` be asked for its minimum width (now, or when it takes the focus)?
    /// Yes while it is managed, does not float, has not answered, and was asked fewer than
    /// three times.
    pub fn min_width_query_wanted(&self, window_id: WindowId) -> bool {
        self.tiled_windows.contains_key(&window_id)
            && !self.floating_windows.contains(&window_id)
            && !self.window_min_widths.contains_key(&window_id)
            && self.min_width_queries.get(&window_id).copied().unwrap_or(0)
                < Self::MAX_MIN_WIDTH_QUERIES
    }

    /// The window was asked for its minimum width and answered `answer` (`None`: it did
    /// not).  Returns true when the answer changed a column, so that the caller lays the
    /// monitor out again.
    pub fn note_min_width_answer(&mut self, window_id: WindowId, answer: Option<u32>) -> bool {
        let asked = self.min_width_queries.entry(window_id).or_insert(0);
        *asked = asked.saturating_add(1);
        match answer {
            Some(width) => self.note_window_min_width(window_id, width),
            None => false,
        }
    }

    /// [`Self::note_min_width_answer`], and the layout pass it asks for: the monitor the
    /// window is on is laid out again (once per window that turns out to have a minimum, not
    /// once per event).
    pub fn learn_min_width(
        &mut self,
        window_id: WindowId,
        answer: Option<u32>,
        backend: &BackendHandle,
    ) {
        if !self.note_min_width_answer(window_id, answer) {
            return;
        }
        if let Some((output, _, _)) = self.locate_window(window_id) {
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    fn edge_auto(&self, id: WindowId) -> bool {
        self.edge_states.get(&id).is_some_and(|s| s.owns_minimize())
    }

    fn edge_minimum(&self, id: WindowId) -> (u32, u32) {
        let native = self.native_limits(id);
        edge_limits(
            (native.min_width, native.min_height),
            self.edge_minimums.get(&id).copied().unwrap_or_default(),
        )
    }

    fn minimize_at_edge(&mut self, id: WindowId, backend: &BackendHandle) {
        if backend.minimize_edge_window(id.as_isize()) {
            self.edge_states.insert(id, EdgeState::Minimizing);
            if self.last_activated == Some(id) {
                self.last_activated = None;
            }
        }
    }

    // Wait out the native location echo filter. Later app-driven resizes also
    // run this check, without ever recording the clipped size as a column width.
    pub fn check_edge_resize(&mut self, id: WindowId, backend: &BackendHandle) {
        let Some(EdgeState::Clipped { target, view, due }) = self.edge_states.get(&id).copied()
        else {
            return;
        };
        if due.is_some_and(|at| at > std::time::Instant::now()) {
            return;
        }
        if self.is_overview() || self.native_move_resize_active(id) || self.source_is_held(id) {
            self.edge_states.insert(id, EdgeState::Moving);
            return;
        }
        self.edge_states.insert(
            id,
            EdgeState::Clipped {
                target,
                view,
                due: None,
            },
        );
        let Some(actual) = Self::live_window_rect(id) else {
            // Retry on the next eligible layout, not on every frame.
            self.edge_states.insert(id, EdgeState::Moving);
            return;
        };
        let requested = self.applied_state.get(&id).map_or(target, |s| s.rect);
        if let Some(floor) = refused_edge_minimum(requested, view, actual) {
            let known = self.edge_minimums.entry(id).or_default();
            *known = edge_limits(*known, floor);
            if target.size.w >= floor.0 && target.size.h >= floor.1 {
                // The app fits if we give up border pixels. Retry with the learned inset.
                self.edge_states.insert(id, EdgeState::Moving);
                self.apply_all(backend);
            } else {
                self.minimize_at_edge(id, backend);
            }
        }
    }

    fn check_edge_resizes(&mut self, backend: &BackendHandle) {
        let now = std::time::Instant::now();
        let ready: Vec<_> = self
            .edge_states
            .iter()
            .filter_map(|(&id, s)| {
                matches!(s, EdgeState::Clipped { due: Some(at), .. } if *at <= now).then_some(id)
            })
            .collect();
        for id in ready {
            self.check_edge_resize(id, backend);
        }
    }

    pub fn handle_edge_restore(&mut self, id: WindowId, backend: &BackendHandle) -> bool {
        if !self.edge_auto(id) {
            return false;
        }
        self.applied_state.remove(&id);
        if self.edge_states[&id] == EdgeState::Restoring {
            self.edge_states.insert(id, EdgeState::Moving);
            self.apply_all(backend);
        } else {
            // END without a Drift restore request is a taskbar selection.
            self.edge_states.insert(id, EdgeState::Manual);
            self.focus_action_window(id, backend);
        }
        true
    }

    /// The window was minimized (`EVENT_SYSTEM_MINIMIZESTART`).  It leaves the strip so
    /// that the other windows close the gap it would leave, and its place is
    /// remembered for [`Self::restore_window`].  A floating window keeps its float
    /// state and is just left alone until it comes back.
    pub fn minimize_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
        if self.edge_auto(window_id) {
            if self.edge_states[&window_id] == EdgeState::Minimizing {
                self.edge_states.insert(window_id, EdgeState::Auto);
            }
            return;
        }
        self.edge_states.remove(&window_id);
        self.edge_minimums.remove(&window_id);
        if !self.tiled_windows.contains_key(&window_id) || self.minimized.contains_key(&window_id) {
            return;
        }
        crate::input::low_level_hook::cancel_window_grab(window_id);
        if self.native_moves.contains_key(&window_id) {
            self.clear_window_insert(window_id);
        }
        let was_fullscreen = self.is_fullscreen(window_id);
        // A minimized window is not fullscreen (the taskbar must come back), does not hold its
        // column as wide as the view and comes back with the frame the application gave it;
        // it is fullscreen (or maximized to the edges) again when it is restored.
        self.leave_sizing_states(window_id, true, backend);

        if self.floating_windows.contains(&window_id) {
            let Some((output, workspace)) = self.float_location(window_id) else {
                return;
            };
            self.minimized.insert(
                window_id,
                MinimizedWindow {
                    output,
                    workspace,
                    slot: None,
                    pin: None,
                    was_fullscreen,
                },
            );
            info!("Floating window {:?} minimized", window_id);
            return;
        }

        let (output, workspace, pin, strip) =
            if let Some((output, edge)) = self.pin_location(window_id) {
                let monitor = self.monitors.get(&output).unwrap();
                let strip = monitor.pins[edge].as_ref().unwrap();
                (output, monitor.active_workspace, Some(strip.ipc_id), strip)
            } else if let Some((output, workspace, _)) = self.locate_window(window_id) {
                (
                    output,
                    workspace,
                    None,
                    &self.monitors.get(&output).unwrap().workspaces[&workspace],
                )
            } else {
                return;
            };
        let Some(mut slot) = strip.slot_of(window_id) else {
            return;
        };
        // Windows minimized from this workspace before: where they sat relative to this
        // one, so that all of them come back in the old order whichever is restored first.
        for earlier in self.minimized.values().filter(|m| {
            m.output == output && m.pin == pin && (pin.is_some() || m.workspace == workspace)
        }) {
            if let Some(earlier_slot) = &earlier.slot {
                slot.learn_from(earlier_slot);
            }
        }
        if let Some(monitor) = self.monitors.get_mut(&output) {
            monitor.remove_window(window_id);
        }
        self.minimized.insert(
            window_id,
            MinimizedWindow {
                output,
                workspace,
                slot: Some(slot),
                pin,
                was_fullscreen,
            },
        );
        self.applied_state.remove(&window_id);
        if self.last_activated == Some(window_id) {
            self.last_activated = None;
        }
        info!("Window {:?} minimized; the strip closes the gap", window_id);
        self.maintain_empty_workspace(output);
        self.reveal_focused_column(output);
        self.apply_layout_for_monitor(output, backend);
    }

    /// The window was restored (`EVENT_SYSTEM_MINIMIZEEND`): put it back where it sat.
    ///
    /// On the workspace it was minimized from it rejoins its column, or gets a column
    /// of its own at its old place, with the width it had.  When the user has gone to
    /// another workspace meanwhile, the window comes back where the user is looking
    /// (they asked for it, and a window hidden at once on an inactive workspace would
    /// look like the restore did nothing).  The restored window takes the focus.
    pub fn restore_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
        let Some(minimized) = self.minimized.remove(&window_id) else {
            return;
        };
        if !self.tiled_windows.contains_key(&window_id) {
            return;
        }
        // Whatever the layout cache knows about the window is stale.
        self.applied_state.remove(&window_id);
        let MinimizedWindow {
            output,
            workspace,
            slot,
            pin,
            was_fullscreen,
        } = minimized;

        let Some(slot) = slot else {
            // A floating window comes back where it floated, on top of the float stack.
            self.touch_float(window_id);
            if let Some((float_output, _)) = self.float_location(window_id) {
                self.apply_layout_for_monitor(float_output, backend);
                self.raise_floats(float_output);
            }
            if was_fullscreen {
                self.set_fullscreen(window_id, true, false, backend);
            }
            return;
        };

        let output = if self.monitors.contains_key(&output) {
            output
        } else {
            match self.monitors.focused_id() {
                Some(focused) => focused,
                None => return,
            }
        };
        {
            let Some(monitor) = self.monitors.get_mut(&output) else {
                return;
            };
            if let Some(pinned) = monitor
                .pins
                .iter_mut()
                .flatten()
                .find(|ws| Some(ws.ipc_id) == pin)
            {
                pinned.put_back(slot);
                monitor.set_focus(window_id);
                self.monitors.set_focused(output);
                self.maintain_empty_workspace(output);
                self.apply_layout_for_monitor(output, backend);
                return;
            }
            let active = monitor.active_workspace;
            let strip = monitor
                .workspaces
                .entry(active)
                .or_insert_with(crate::layout::Workspace::new);
            let column = if workspace == active {
                strip.put_back(slot)
            } else {
                strip.insert_slot_after_active(slot)
            };
            strip.remember_focus(window_id);
            monitor.focus_column = Some(column);
            monitor.focus_window = Some(window_id);
            monitor.focus_ring.push(window_id);
        }
        self.monitors.set_focused(output);
        info!("Window {:?} restored into its column", window_id);
        self.maintain_empty_workspace(output);
        self.reveal_focused_column(output);
        self.apply_layout_for_monitor(output, backend);
        if self.maximized_edges.contains(&window_id) {
            // It comes back maximized to the edges: its column is as wide as the view again.
            self.hold_slot(window_id);
            self.applied_state.remove(&window_id);
            self.apply_layout_for_monitor(output, backend);
        }
        if was_fullscreen {
            self.set_fullscreen(window_id, true, false, backend);
        }
    }

    fn get_target_output(&self, window: &WindowInfo) -> OutputId {
        let window_center = Point::new(
            window.bounds.loc.x + window.bounds.size.w as i32 / 2,
            window.bounds.loc.y + window.bounds.size.h as i32 / 2,
        );
        for (output_id, monitor) in self.monitors.iter() {
            if monitor.bounds.contains_point(window_center) {
                return *output_id;
            }
        }
        self.monitors.focused_id().unwrap_or_else(|| {
            self.monitors
                .keys()
                .next()
                .copied()
                .unwrap_or(OutputId::from_name("default"))
        })
    }

    fn view_width_for_monitor(monitor: &Monitor, config: &LayoutConfig) -> i32 {
        Self::view_width_for_work_area(Self::strip_work_area(monitor, config), config)
    }

    fn view_width_for_work_area(work_area: Rect, config: &LayoutConfig) -> i32 {
        Self::tiling_rect_in(work_area, config).size.w as i32
    }

    /// Y coordinate just below the bottom edge of every monitor: the parking
    /// lot for tiles that are scrolled completely out of view.
    fn parking_y(&self) -> i32 {
        self.monitors
            .values()
            .map(|m| m.bounds.bottom())
            .max()
            .unwrap_or(0)
            + 64
    }

    /// Find `window_id` on any monitor and workspace.
    /// Returns `(monitor, workspace id, column index)`.
    pub fn locate_window(&self, window_id: WindowId) -> Option<(OutputId, i32, usize)> {
        for (output_id, monitor) in self.monitors.iter() {
            for (workspace_id, workspace) in &monitor.workspaces {
                if let Some(column_idx) = workspace.find_window_column(window_id) {
                    return Some((*output_id, *workspace_id, column_idx));
                }
            }
        }
        None
    }

    /// Scroll the focused monitor's active workspace so that its focused column
    /// is fully visible.  Called after a window was added (new windows take the
    /// focus), so that a window opened beyond the right edge scrolls into view
    /// instead of landing off screen.
    pub fn reveal_focused(&mut self) {
        if let Some(output_id) = self.monitors.focused_id() {
            self.reveal_focused_column(output_id);
        }
    }

    /// Scroll the active workspace of `focused_output` the least amount that
    /// brings the focused column fully into view.  A column that is already
    /// visible is left where it is (no scroll), and the offset stays inside the
    /// valid range.
    fn reveal_focused_column(&mut self, focused_output: OutputId) {
        if self.gesture_output == Some(focused_output) {
            return;
        }
        let from = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.workspace())
            .map(|w| w.scroll_offset.x)
            .unwrap_or(0);
        self.refresh_strip_widths(focused_output);
        let cfg = self.active_workspace_config(focused_output).clone();
        let focus_col = self.monitors.get(&focused_output).and_then(|m| {
            m.focus_column.or_else(|| {
                m.pin_index(m.focus_window?)?;
                m.workspace()?.remembered_focus().map(|(index, _)| index)
            })
        });
        let view_width = self
            .monitors
            .get(&focused_output)
            .map(|m| Self::view_width_for_monitor(m, &cfg));
        let default_width = match (view_width, self.monitors.get(&focused_output)) {
            (Some(vw), Some(m)) => m
                .workspace()
                .map(|w| Self::workspace_default_width(w, vw, &cfg)),
            _ => None,
        };

        if let (Some(col_idx), Some(vw), Some(col_w)) = (focus_col, view_width, default_width) {
            let gap = cfg.column_gap;
            if let Some(monitor) = self.monitors.get_mut(&focused_output) {
                let focused = monitor.focus_window;
                if let Some(workspace) = monitor.workspace_mut() {
                    if let Some(id) = focused {
                        workspace.remember_focus(id);
                    }
                    workspace.reveal_with_policy(
                        col_idx,
                        col_w,
                        gap,
                        vw,
                        cfg.center_focused_column,
                        cfg.always_center_single_column,
                    );
                }
            }
        }
        let target = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.workspace())
            .map(|w| w.scroll_offset.x)
            .unwrap_or(from);
        self.queue_view(focused_output, from, target);
    }

    fn hide_inactive_workspace_windows_for_monitor(
        &mut self,
        output_id: OutputId,
        backend: &BackendHandle,
    ) {
        let Some(monitor) = self.monitors.get(&output_id) else {
            return;
        };
        let active_ws = monitor.active_workspace;
        let to_hide: Vec<WindowId> = monitor
            .workspaces
            .iter()
            .filter(|(ws_id, _)| **ws_id != active_ws)
            .flat_map(|(_, ws)| ws.columns.iter())
            .flat_map(|column| column.tiles.iter().map(|tile| tile.window_id))
            .filter(|wid| {
                !self.edge_auto(*wid)
                    && !self.sticky_windows.contains(wid)
                    && !self.transitions.retained(*wid)
            })
            .collect();

        for wid in to_hide {
            // Treat inactive-workspace visibility as authoritative rather than
            // trusting applied_state. The shell/taskbar can re-show hidden HWNDs
            // behind wiri's back, especially app-hosted terminal windows.
            let _ = backend.show_window(wid.as_isize(), false);
            #[cfg(test)]
            {
                self.win32_call_count += 1;
            }
            self.note_hidden(wid);
        }
    }

    pub fn effective_column_width(
        num_columns: usize,
        view_width: impl Into<f64>,
        config: &LayoutConfig,
    ) -> i32 {
        let view_width = view_width.into();
        match config.column_width_mode {
            ColumnWidthMode::Fixed => config.column_width as i32,
            ColumnWidthMode::Proportional => {
                if num_columns == 0 {
                    config.column_width as i32
                } else {
                    Self::auto_column_width(
                        &vec![None; num_columns],
                        view_width,
                        config.column_gap,
                        config,
                    )
                }
            }
        }
    }

    /// Narrowest column the equal split of proportional mode may produce.
    ///
    /// The historic floor is half of `column_width`.  With `max_visible_columns`
    /// set (the default config uses 3) the floor is also the width at which that
    /// many columns exactly fill the view, so a fourth window scrolls into view
    /// instead of squeezing every column down to a sliver.
    fn min_proportional_width(view_width: impl Into<f64>, gap: i32, cfg: &LayoutConfig) -> i32 {
        let historic = cfg.column_width as i32 / 2;
        if cfg.max_visible_columns == 0 {
            return historic;
        }
        let k = cfg.max_visible_columns as i32;
        let share = ((view_width.into() - (gap * (k - 1)) as f64) / k as f64).floor() as i32;
        historic.max(share)
    }

    /// Width of a column that has no explicit width of its own.
    ///
    /// Fixed mode: the configured pixel width.  Proportional mode: the columns
    /// without an explicit width split whatever the explicitly sized ones leave
    /// over, but never get narrower than [`Self::min_proportional_width`].
    fn auto_column_width(
        explicit: &[Option<u32>],
        view_width: impl Into<f64>,
        gap: i32,
        cfg: &LayoutConfig,
    ) -> i32 {
        let view_width = view_width.into();
        match cfg.column_width_mode {
            ColumnWidthMode::Fixed => cfg.column_width as i32,
            ColumnWidthMode::Proportional => {
                let n_auto = explicit.iter().filter(|w| w.is_none()).count() as i32;
                if n_auto == 0 {
                    return cfg.column_width as i32;
                }
                let explicit_total: i32 = explicit.iter().flatten().map(|w| *w as i32).sum();
                let total_gaps = gap * (explicit.len() as i32 - 1).max(0);
                let available = view_width - total_gaps as f64 - explicit_total as f64;
                ((available / n_auto as f64).floor() as i32)
                    .max(Self::min_proportional_width(view_width, gap, cfg))
            }
        }
    }

    /// Width of every column of a workspace, in order.  A column with an
    /// explicit width (set by the width presets or the grow/shrink actions)
    /// keeps it in both layout modes; the rest get [`Self::auto_column_width`].
    pub fn column_widths(
        explicit: &[Option<u32>],
        view_width: impl Into<f64>,
        gap: i32,
        cfg: &LayoutConfig,
    ) -> Vec<i32> {
        Self::column_widths_with_minimums(explicit, &[], view_width, gap, cfg).0
    }

    /// [`Self::column_widths_with_limits`] without maximums: for columns that cannot be
    /// made narrower than `mins` (the widest minimum of the windows in each; missing or 0 =
    /// no limit), and the width a column without a width of its own gets.
    pub fn column_widths_with_minimums(
        explicit: &[Option<u32>],
        mins: &[u32],
        view_width: impl Into<f64>,
        gap: i32,
        cfg: &LayoutConfig,
    ) -> (Vec<i32>, i32) {
        Self::column_widths_with_limits(explicit, mins, &[], view_width, gap, cfg)
    }

    /// [`Self::column_widths`] for columns that cannot be made narrower than `mins` (the
    /// widest minimum of the windows in each; missing or 0 = no limit) nor wider than
    /// `maxs` (the smallest maximum of the windows in each; missing or 0 = no limit), and
    /// the width a column without a width of its own gets.
    ///
    /// A column is never narrower than its minimum: asking a Windows Terminal window for
    /// less than its ~462 px only makes it overlap its neighbour.  An explicit width below
    /// the minimum is raised to it, one above the maximum (a window rule's `max-width`) is
    /// cut to it; when a column's limits clash the minimum wins.  A column without a width
    /// of its own whose limits are not met by the share it would get keeps its limit, and
    /// the others split what is left (in proportional mode; in fixed mode the others keep
    /// the configured width).
    pub fn column_widths_with_limits(
        explicit: &[Option<u32>],
        mins: &[u32],
        maxs: &[u32],
        view_width: impl Into<f64>,
        gap: i32,
        cfg: &LayoutConfig,
    ) -> (Vec<i32>, i32) {
        let view_width = view_width.into();
        let min_of = |i: usize| mins.get(i).copied().unwrap_or(0);
        let max_of = |i: usize| maxs.get(i).copied().unwrap_or(0);
        // `width` held to the limits of column `i`.
        let held = |i: usize, width: u32| -> u32 {
            let width = width.max(min_of(i));
            match max_of(i) {
                0 => width,
                max => width.min(max.max(min_of(i))),
            }
        };
        let mut fixed: Vec<Option<u32>> = explicit
            .iter()
            .enumerate()
            .map(|(i, w)| w.map(|w| held(i, w)))
            .collect();
        let mut auto = Self::auto_column_width(&fixed, view_width, gap, cfg);
        // Every pass fixes at least one more column or stops: at most one pass per column.
        for _ in 0..fixed.len() {
            let mut changed = false;
            for (i, width) in fixed.iter_mut().enumerate() {
                if width.is_none() {
                    let wanted = held(i, auto.max(0) as u32);
                    if wanted as i32 != auto {
                        *width = Some(wanted);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
            auto = Self::auto_column_width(&fixed, view_width, gap, cfg);
        }
        let widths = fixed
            .iter()
            .map(|w| w.map(|w| w as i32).unwrap_or(auto))
            .collect();
        (widths, auto)
    }

    /// The explicit width, the minimum width and the maximum width of every column of
    /// `workspace`, in order.
    fn column_inputs(
        workspace: &crate::layout::workspace::Workspace,
    ) -> (Vec<Option<u32>>, Vec<u32>, Vec<u32>) {
        let mut explicit = Vec::with_capacity(workspace.columns.len());
        let mut mins = Vec::with_capacity(workspace.columns.len());
        let mut maxs = Vec::with_capacity(workspace.columns.len());
        for column in &workspace.columns {
            explicit.push(column.width);
            mins.push(column.min_width());
            maxs.push(column.max_width());
        }
        (explicit, mins, maxs)
    }

    /// The width a column without explicit width gets on `workspace`.
    fn workspace_default_width(
        workspace: &crate::layout::workspace::Workspace,
        view_width: impl Into<f64>,
        cfg: &LayoutConfig,
    ) -> i32 {
        let view_width = view_width.into();
        let (explicit, mins, maxs) = Self::column_inputs(workspace);
        if explicit.is_empty() {
            return Self::effective_column_width(0, view_width, cfg);
        }
        Self::column_widths_with_limits(&explicit, &mins, &maxs, view_width, cfg.column_gap, cfg).1
    }

    /// Wake the main loop's workspace watch when the focused monitor's active workspace is not
    /// the one it was last told about.  A compare per layout pass; the notification is a
    /// stored permit, so a change that nobody is waiting for yet is not lost.
    fn note_focused_workspace(&mut self) {
        let now = self
            .monitors
            .focused()
            .map(|m| (m.output_id, m.active_workspace_id()));
        if workspace_changed(&mut self.last_noted_workspace, now) {
            crate::ipc::notify_workspace_maybe_changed();
        }
    }

    pub fn apply_layout_for_monitor(&mut self, output_id: OutputId, backend: &BackendHandle) {
        self.apply_layout_for_monitor_with_activation(output_id, backend, true);
    }

    /// Size-only actions preserve the caller's native foreground. Other layout
    /// callers retain the normal once-per-target activation behavior.
    fn apply_layout_for_monitor_with_activation(
        &mut self,
        output_id: OutputId,
        backend: &BackendHandle,
        activate_focus: bool,
    ) {
        self.carry_scratchpad(output_id);
        self.refresh_source_placements(backend);
        self.note_focused_workspace();
        self.refresh_strip_widths(output_id);
        // After `restore_all` nothing is laid out any more (see `shut_down`).
        if self.shut_down {
            return;
        }
        // Tabbed sizing is a column property. Record inheritance before hiding/showing
        // a selection or computing indicator reservations, including newly inserted tabs.
        self.sync_tabbed_sizing(output_id);
        // -- Item 3: auto-tile threshold check (must run before borrowing monitor).
        // When threshold is set and the active workspace exceeds it, auto-engage
        // overview zoom so the user can see everything at a glance. We compute
        // the zoom once and only mutate self.overview if it changed; the rest of
        // this function then renders with the new zoom.
        if let Some(threshold) = self.auto_tile_threshold {
            if self.overview.is_none() {
                let cfg = self.active_workspace_config(output_id);
                let (col_count, vw) = match self.monitors.get(&output_id).and_then(|m| {
                    m.workspace()
                        .map(|w| (w.columns.len(), Self::view_width_for_monitor(m, cfg)))
                }) {
                    Some(v) => v,
                    None => return,
                };
                if col_count > threshold {
                    let cw = Self::effective_column_width(col_count, vw, cfg);
                    let total =
                        col_count as i32 * cw + (col_count as i32 - 1).max(0) * cfg.column_gap;
                    let zoom = if total > vw {
                        (vw as f64 / total as f64).min(1.0)
                    } else {
                        1.0
                    };
                    if zoom < 1.0 {
                        info!(
                            "auto-tile threshold exceeded ({} > {}); engaging overview zoom {:.2}",
                            col_count, threshold, zoom
                        );
                        // Item 4: store the auto-zoom factor separately so we do NOT
                        // mutate `self.overview` (the user might want overview off).
                        // `calculate_positions` will pick it up via `effective_zoom`.
                        self.auto_tile_zoom = Some(zoom);
                    } else {
                        // Below threshold or fits — clear the auto-zoom.
                        self.auto_tile_zoom = None;
                    }
                } else {
                    // Column count is within threshold — clear any leftover auto-zoom.
                    self.auto_tile_zoom = None;
                }
            }
        }

        let overview_active = self.is_overview();
        if overview_active {
            // niri's workspace stack follows the focused workspace; do it before the
            // scene is built so a keyboard/IPC switch pans instead of jumping.
            self.retarget_overview_vertical_camera();
        }
        if overview_active {
            self.refresh_overview_sources(backend);
        }
        if !overview_active {
            self.hide_inactive_tabs_for_monitor(output_id, backend);
            self.hide_inactive_workspace_windows_for_monitor(output_id, backend);
            self.sync_tab_sizing_styles(output_id, backend);
            self.reconcile_floats(output_id, backend);
        }
        self.refresh_maximized_widths(output_id);

        let monitor = match self.monitors.get(&output_id) {
            Some(m) => m,
            None => return,
        };
        let workspace = match monitor.workspace() {
            Some(w) => w,
            None => return,
        };

        // Per-monitor layout config (falls through to `self.config` when no
        // `output { layout { … } }` override is present for this monitor).
        // Cloned so the rest of this function can hold it across the
        // interleaved `&mut self.applied_state` updates that drive selective
        // Win32 calls without fighting the borrow checker.  `LayoutConfig`
        // is a small struct (~20 fields, no large allocations) so the clone
        // cost is negligible vs the Win32 calls it gates.
        let eff_cfg: LayoutConfig = self.active_workspace_config(output_id).clone();

        // Subtract reserved screen-edge pixels (for external bars / panels)
        // before applying outer_gaps so the two insets compose correctly.
        let work_rect = Self::tiling_work_rect(monitor, &eff_cfg);

        // Collect the window IDs on this monitor's active workspace.  In
        // overview mode we also need the union across every workspace so the
        // fullscreen-hide check (below) and the final cached_bounds write-back
        // know which tiles to consider.
        let monitor_window_ids: std::collections::HashSet<WindowId> = if overview_active {
            monitor
                .workspaces
                .values()
                .flat_map(|ws| ws.columns.iter())
                .flat_map(|c| c.tiles.iter().map(|t| t.window_id))
                .collect()
        } else {
            workspace
                .columns
                .iter()
                .flat_map(|c| c.tiles.iter().map(|t| t.window_id))
                .collect()
        };

        // Fullscreen and maximized tiles keep their slot in the strip: it is laid out like any
        // other, and the window is drawn over the monitor (fullscreen) or the work area
        // (maximized to the edges) in its place, shifted by whatever the strip is scrolled by
        // (see `sizing.rs`).  Nothing else is hidden or moved for them.
        let draw_modes: HashMap<WindowId, DrawMode> = if overview_active {
            HashMap::new()
        } else {
            self.sizing_draw_modes(&monitor_window_ids)
        };

        // Snapshot the per-tile ConfigureThrottle intents before positioning.
        // We need an immutable borrow of the workspace to get tile intents, then a
        // mutable one afterwards to call mark_sent(). Collect the intents now.
        // In overview mode we collect across ALL workspaces so every tile is
        // throttle-aware regardless of which workspace owns it.
        let tile_intents: HashMap<WindowId, ConfigureIntent> = {
            let monitor = self.monitors.get(&output_id).unwrap();
            if overview_active {
                monitor
                    .workspaces
                    .values()
                    .flat_map(|ws| ws.columns.iter())
                    .flat_map(|col| col.tiles.iter())
                    .map(|tile| (tile.window_id, tile.configure_throttle.intent()))
                    .collect()
            } else {
                let workspace = monitor.workspace().unwrap();
                workspace
                    .columns
                    .iter()
                    .flat_map(|col| col.tiles.iter())
                    .map(|tile| (tile.window_id, tile.configure_throttle.intent()))
                    .collect()
            }
        };

        // Compute positions.  Outside the overview this is the active workspace's
        // strip; in the overview it is niri's camera over every workspace of the
        // monitor, with or without a DWM host (only the sink's presence decides
        // whether the rects become thumbnails or real HWND placements).  A real
        // HWND cannot be cropped to its workspace rectangle, so the hostless path
        // (tests and --headless only; the daemon always installs the host) places
        // the full rect where the live host would draw a cropped thumbnail.
        let mut overview_clips: HashMap<WindowId, Rect> = HashMap::new();
        let positions: Vec<(WindowId, Rect)> = if overview_active {
            let (positions, clips) = self.workspace_overview_scene(output_id);
            overview_clips = clips.into_iter().collect();
            positions
        } else {
            // Item 5: branch on per-workspace layout mode.
            use crate::layout::workspace::WorkspaceLayout;
            match workspace.layout_mode {
                WorkspaceLayout::BStack => {
                    self.calculate_positions_bstack(workspace, work_rect, &eff_cfg)
                }
                WorkspaceLayout::Spiral => self.calculate_positions_spiral(workspace, work_rect),
                WorkspaceLayout::Scrolling => self.calculate_positions(
                    workspace,
                    Self::precise_tiling_area(monitor, &eff_cfg),
                    &eff_cfg,
                ),
            }
        };

        let positions: Vec<(WindowId, Rect)> =
            if draw_modes.is_empty() || self.effective_zoom() < 1.0 {
                positions
            } else {
                Self::apply_sizing_states(
                    positions,
                    &draw_modes,
                    work_rect,
                    Self::strip_work_area(monitor, &eff_cfg),
                    monitor.bounds,
                )
            };

        // Workspace-slide animation bias (niri parity).  While a workspace
        // switch is in flight the engine reads `workspace_slide_offset(oid)`
        // and adds it as a Y-axis bias to every tile on the active workspace
        // so the new workspace appears to slide in from above/below.  No-op
        // in overview mode (overview already lays out workspaces vertically)
        // and when no slide is active (returns 0.0).
        let slide_offset_y = if !overview_active {
            self.gesture_workspace_offset
                .filter(|(output, _)| *output == output_id)
                .map_or_else(
                    || self.animation.workspace_slide_offset(output_id),
                    |(_, value)| value,
                ) as i32
        } else {
            0
        };
        let positions: Vec<(WindowId, Rect)> = if slide_offset_y != 0 {
            positions
                .into_iter()
                .map(|(wid, r)| {
                    let shifted = Rect::new(r.loc.x, r.loc.y + slide_offset_y, r.size.w, r.size.h);
                    (wid, shifted)
                })
                .collect()
        } else {
            positions
        };

        // Park columns that are scrolled completely out of view below every
        // monitor, so they neither show up on a neighbouring monitor nor lie on
        // top of the visible tiles.  The parked rect is independent of the
        // scroll offset, so scrolling does not re-position invisible windows.
        // (Not while overview or a workspace slide is positioning tiles
        // outside the monitor on purpose.)
        let positions: Vec<(WindowId, Rect)> = if overview_active || slide_offset_y != 0 {
            positions
        } else {
            let view = monitor.bounds;
            let park_y = self.parking_y();
            positions
                .into_iter()
                .map(|(wid, r)| (wid, parked_rect(r, view, park_y)))
                .collect()
        };

        let mut positions = positions;
        let pinned = !overview_active
            && monitor
                .pins
                .iter()
                .any(|p| p.as_ref().is_some_and(|s| !s.columns.is_empty()));
        let multi_display = !overview_active && self.monitors.len() > 1;
        let mut clipped = HashSet::new();
        let mut direct = HashSet::new();
        let mut edge_changes = Vec::new();
        let park_y = self.parking_y();
        if pinned {
            positions.extend(self.pin_positions(monitor, &eff_cfg));
        }
        if !overview_active && (pinned || multi_display || !self.edge_states.is_empty()) {
            use crate::layout::AnimationTarget::{ScrollX, WorkspaceX};
            let moving = slide_offset_y != 0
                || self.gesture_output == Some(output_id)
                || self.transitions.workspace_active(output_id)
                || self.animation.get_value(&ScrollX(output_id)).is_some()
                || self.animation.get_value(&WorkspaceX(output_id)).is_some();
            let bounds = monitor.bounds;
            positions.retain_mut(|(id, rect)| {
                let prior = self.edge_states.get(id).copied();
                let exact = draw_modes.get(id) == Some(&DrawMode::Exact);
                let strip = pinned && !exact && monitor.pin_index(*id).is_none();
                let crosses = multi_display && !exact && self.monitors.values()
                    .any(|m| !m.bounds.intersects(bounds) && m.bounds.intersects(*rect));
                if !strip && !crosses && prior.is_none() {
                    return true;
                }
                if self.native_move_resize_active(*id) || self.source_is_held(*id) {
                    return true;
                }
                // Pins reserve horizontal space only. Already parked tiles must
                // never count as visible just because they no longer cross a seam.
                let mut view = if crosses || rect.loc.y >= park_y { bounds } else { *rect };
                if strip {
                    view.loc.x = work_rect.loc.x;
                    view.size.w = work_rect.size.w;
                }
                let action = edge_plan(*rect, view, self.edge_minimum(*id), moving, prior, park_y);
                let target = match action {
                    EdgeAction::Place(r) => r,
                    EdgeAction::Restore(_) | EdgeAction::Minimize => {
                        edge_changes.push((*id, action, None));
                        return false;
                    }
                    EdgeAction::Hold => return false,
                };
                let partial = target != *rect;
                if !partial && prior.is_none() {
                    return true;
                }
                direct.insert(*id);
                let next = if partial {
                    clipped.insert(*id);
                    if prior == Some(EdgeState::Manual) {
                        prior
                    } else if moving || target.loc.y >= park_y {
                        Some(EdgeState::Moving)
                    } else if matches!(prior, Some(EdgeState::Clipped { target: t, view: v, .. }) if t == target && v == view) {
                        prior
                    } else {
                        Some(EdgeState::Clipped {
                            target,
                            view,
                            due: Some(std::time::Instant::now() + std::time::Duration::from_millis(300)),
                        })
                    }
                } else {
                    None
                };
                edge_changes.push((*id, action, next));
                *rect = target;
                true
            });
        }

        // Snapshot positions for later write-back to Tile.cached_bounds so that
        // LayoutElement::bounds() returns the most recently computed rect.
        let position_map: HashMap<WindowId, Rect> = positions.iter().copied().collect();
        let focused = if Some(output_id) == self.monitors.focused_id() {
            monitor.focus_window
        } else {
            None
        };
        // niri-parity smart borders: when the active workspace has exactly
        // one column with exactly one tile, suppress the per-tile DWM border
        // colour (gives more usable space when there's nothing to delimit).
        // Cached as a u32 sentinel (0xFFFFFFFE — distinct from the
        // 0xFFFFFFFF "unset" cache marker so we don't get spurious cache
        // hits) and resolved against the live workspace state up-front.
        const SMART_BORDERS_SENTINEL: u32 = 0xFFFF_FFFE;
        let smart_no_border = if eff_cfg.smart_borders && !overview_active {
            self.monitors
                .get(&output_id)
                .and_then(|m| m.workspace())
                .map(|ws| ws.columns.len() == 1 && ws.columns[0].tiles.len() == 1)
                .unwrap_or(false)
        } else {
            false
        };

        // When `true`, the overview pass routes per-tile geometry to the
        // installed DWM-thumbnail sink instead of resizing live HWNDs.
        // This leaves the real windows alone (no SetWindowPos, no
        // ShowWindow, no border colour change) so applications keep
        // rendering at their normal size while their thumbnails appear
        // in the transparent overview host.
        let use_thumbnail_overview = overview_active && self.thumbnail_overview.is_some();

        // Track which windows had set_window_position called so we can mark_sent() afterwards.
        let mut applied_windows: HashSet<WindowId> = HashSet::new();
        // Windows whose position was rejected enough times to trigger auto-float.
        // With the batched positioning path the per-window failure tracking is
        // delegated to set_window_positions_batched's internal fallback; this vec
        // is kept for API compatibility with the auto-float block below.
        let mut windows_to_auto_float: Vec<WindowId> = Vec::new();
        // Batch-positioning accumulator: collect (hwnd, inset_rect, flags, window_id) tuples
        // during the tile loop, then commit all positions in a single render frame via
        // BeginDeferWindowPos / DeferWindowPos / EndDeferWindowPos after the loop.
        // Each entry also carries the window_id so we can update applied_state afterwards.
        let mut batch_positions: Vec<(
            isize,
            Rect,
            windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
            WindowId,
        )> = Vec::new();
        // The width this pass asks each window for, in pixels of the whole tile.  niri asks
        // again for the column's width *intent* on every layout pass
        // (`scrolling.rs:1293-1300`, `column.update_tile_sizes`); once that request is
        // narrower than the size a window chose for itself, the request governs again.
        let mut requested_tile_widths: HashMap<WindowId, i32> = HashMap::new();

        for (id, action, next) in edge_changes {
            self.animating_rects.remove(&id);
            if action == EdgeAction::Minimize {
                self.minimize_at_edge(id, backend);
                continue;
            }
            if matches!(action, EdgeAction::Restore(_)) {
                if BackendHandle::restore_edge_window(id.as_isize()) {
                    self.edge_states.insert(id, EdgeState::Restoring);
                }
                continue;
            }
            if let Some(state) = next {
                if matches!(state, EdgeState::Clipped { due: Some(_), .. }) {
                    if let Some(wake) = &self.animation_wake {
                        wake.notify_one();
                    }
                }
                self.edge_states.insert(id, state);
            } else {
                self.edge_states.remove(&id);
                self.edge_minimums.remove(&id);
            }
        }

        for (window_id, rect) in positions {
            if self.native_move_resize_active(window_id)
                || crate::window::source_placement_bound(window_id.as_isize())
            {
                continue;
            }
            // niri-parity thumbnail overview: route every tile's rect
            // to the sink and DON'T touch the source HWND.  The sink
            // composites scaled live previews via DwmRegisterThumbnail
            // so we never SetWindowPos / ShowWindow / change borders on
            // the real windows while overview is active.
            if use_thumbnail_overview {
                if let Some(sink) = &self.thumbnail_overview {
                    // Keep previews inside their own row as the camera pans.
                    let clip = overview_clips.get(&window_id).copied();
                    sink.update_thumbnail_clipped(window_id, rect, clip);
                }
                continue;
            }
            if self.floating_windows.contains(&window_id) {
                continue;
            }
            // Overview includes inactive workspaces: resolve each tile's styling
            // from its owning workspace, not from the active workspace's config.
            // Clone before updating applied_state so no config borrow spans writes.
            let overview_cfg = if overview_active {
                self.locate_window(window_id).map(|(output, ws_id, _)| {
                    self.effective_config_for_workspace(output, ws_id).clone()
                })
            } else {
                None
            };
            let eff_cfg = overview_cfg.as_ref().unwrap_or(&eff_cfg);

            // Resolve the focused colour for this tile, including the live
            // Windows accent (cached for 30 s) and its configured fallback.
            let resolved_focused_color: String = match eff_cfg.border_color_focused_mode {
                BorderColorMode::Fixed => eff_cfg.border_color_focused.clone(),
                BorderColorMode::WindowsAccent => {
                    match crate::backend::accent::current_windows_accent_rgba() {
                        Some([r, g, b, _a]) => format!("#{:02x}{:02x}{:02x}", r, g, b),
                        None => eff_cfg.border_color_focused.clone(),
                    }
                }
            };
            let border_color_focused_u32 = parse_color_to_u32(&resolved_focused_color);
            let border_color_normal_u32 = parse_color_to_u32(&eff_cfg.border_color);
            let border_color_urgent_u32 = parse_color_to_u32(&eff_cfg.border_color_urgent);

            let draw_mode = draw_modes
                .get(&window_id)
                .copied()
                .unwrap_or(DrawMode::Inset);

            let is_focused = focused == Some(window_id);
            let should_be_visible = true;

            // Target values for this tile.  Priority order:
            // 1. smart-borders suppresses all colour when lone tile opt-in.
            // 2. urgent windows get the urgent (red) colour regardless of focus.
            // 3. focused → focused colour; otherwise → normal colour.
            let is_urgent = self.urgent_windows.contains(&window_id);
            let new_border_color = if smart_no_border || eff_cfg.effects.border.off {
                SMART_BORDERS_SENTINEL
            } else if is_urgent {
                border_color_urgent_u32
            } else if is_focused {
                border_color_focused_u32
            } else {
                border_color_normal_u32
            };
            // The alpha: the opacity of the window's rule times the dimming of an unfocused
            // window.  Nothing asking for either keeps the sentinel, so that no
            // SetLayeredWindowAttributes is issued unnecessarily.
            let new_opacity: u32 = rules::wanted_alpha(
                eff_cfg.dim_unfocused,
                is_focused,
                self.effective_rule_opacity(window_id),
                self.applied_state
                    .get(&window_id)
                    .map_or(NO_ALPHA, |s| s.opacity),
            );

            // Every tile gets the same inset, focused or not.  A focus-
            // dependent size means each focus change resizes two windows
            // (terminals re-wrap their text, browsers re-layout) and lets a
            // focus flap turn into an endless SetWindowPos storm.  Focus is
            // shown with the DWM border colour instead of with geometry.
            // A tile that is fullscreen or maximized to the edges has no border around it.
            let inset = if draw_mode == DrawMode::Inset {
                let inset = self.rule_border_inset(window_id, &eff_cfg);
                if clipped.contains(&window_id) {
                    // Give up border pixels before violating a native minimum.
                    edge_inset(rect, self.edge_minimum(window_id), inset)
                } else {
                    inset
                }
            } else {
                0
            };
            let geometry = self.resolved_window_geometry(
                window_id,
                rect,
                &eff_cfg,
                inset,
                !overview_active
                    && !pinned
                    && !clipped.contains(&window_id)
                    && draw_mode == DrawMode::Inset,
            );
            let inset_rect = geometry.window;
            if !clipped.contains(&window_id) {
                requested_tile_widths.insert(window_id, inset_rect.size.w as i32 + 2 * inset);
            }

            // The corner radius the config asks for, as the preference DWM understands (windows
            // keep what they have when it asks for none, and on Windows 10 there is nothing to ask).
            let new_corner: u32 = match self
                .rule_corner_radius(window_id, output_id)
                .or(eff_cfg.effects.corner_radius)
            {
                Some(n) if crate::backend::osversion::supports_rounded_corners() => {
                    decor::dwm_corner_for(n).0 as u32
                }
                _ => CORNER_NOT_ASKED,
            };

            // Check configure throttle intent — skip position if NotNeeded or Throttled.
            let intent = tile_intents
                .get(&window_id)
                .copied()
                .unwrap_or(ConfigureIntent::ShouldSend);
            let skip_pos = !direct.contains(&window_id)
                && matches!(
                    intent,
                    ConfigureIntent::NotNeeded | ConfigureIntent::Throttled
                );

            // ---- Applied-state cache lookup ----
            let prior = self
                .applied_state
                .get(&window_id)
                .cloned()
                .unwrap_or_else(AppliedState::unset);

            // Fast-path: everything is identical — no Win32 calls needed.
            // (Position is only compared when the throttle would allow sending it.)
            let new_backdrop = Self::backdrop_str_to_u32(&eff_cfg.backdrop);
            let pos_identical = skip_pos || prior.rect == inset_rect;
            if prior.visible == should_be_visible
                && prior.border_color == new_border_color
                && prior.opacity == new_opacity
                && prior.focused == is_focused
                && prior.backdrop == new_backdrop
                && prior.corner == new_corner
                && pos_identical
            {
                continue;
            }

            // 0. Corner preference (once per change of the request).
            if prior.corner != new_corner {
                if new_corner != CORNER_NOT_ASKED {
                    self.apply_corner_for_window(window_id.as_isize(), new_corner as i32);
                } else if prior.corner != CORNER_UNSET {
                    // The request went away: give the window DWM's own choice back.
                    self.apply_corner_for_window(window_id.as_isize(), 0);
                }
                self.applied_state
                    .entry(window_id)
                    .or_insert_with(AppliedState::unset)
                    .corner = new_corner;
            }

            // ---- Selective Win32 calls ----

            // 1. Visibility
            if prior.visible != should_be_visible {
                let _ = backend.show_window(window_id.as_isize(), should_be_visible);
                #[cfg(test)]
                {
                    self.win32_call_count += 1;
                }
                self.applied_state
                    .entry(window_id)
                    .or_insert_with(AppliedState::unset)
                    .visible = should_be_visible;
            }

            // 2. Border color
            if prior.border_color != new_border_color {
                if new_border_color == SMART_BORDERS_SENTINEL {
                    // smart-borders → push the "no colour" sentinel so DWM
                    // reverts to the system default border (effectively no
                    // wiri-painted outline on the lone tile).
                    self.set_dwm_border_color_none(window_id.as_isize());
                } else {
                    let color_str: &str = if is_focused {
                        // Use the resolved focused colour — handles the
                        // `WindowsAccent` mode + fallback already.
                        &resolved_focused_color
                    } else {
                        &eff_cfg.border_color
                    };
                    self.set_dwm_border_color(window_id.as_isize(), color_str);
                }
                #[cfg(test)]
                {
                    self.win32_call_count += 1;
                }
                self.applied_state
                    .entry(window_id)
                    .or_insert_with(AppliedState::unset)
                    .border_color = new_border_color;
            }

            // 3. Opacity (only when dimming is active)
            if new_opacity != 0xFFFF_FFFF && prior.opacity != new_opacity {
                let opacity_f32 = new_opacity as f32 / 255.0;
                self.apply_window_opacity(window_id.as_isize(), opacity_f32);
                #[cfg(test)]
                {
                    self.win32_call_count += 1;
                }
                self.applied_state
                    .entry(window_id)
                    .or_insert_with(AppliedState::unset)
                    .opacity = new_opacity;
            }

            // 4. Position (subject to ConfigureIntent throttle)
            if !skip_pos && prior.rect != inset_rect {
                debug!(
                    "Positioning window {} at ({},{}) {}x{}",
                    window_id,
                    inset_rect.loc.x,
                    inset_rect.loc.y,
                    inset_rect.size.w,
                    inset_rect.size.h
                );

                if draw_mode == DrawMode::Exact {
                    // The frame of a fullscreen window is gone: it is placed exactly, at once
                    // (an animation frame would be placed with the invisible border of the old
                    // frame added), and its z-order is left alone.
                    let placed = backend
                        .set_window_position_exact(
                            window_id.as_isize(),
                            inset_rect,
                            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                        )
                        .is_ok();
                    #[cfg(test)]
                    {
                        self.win32_call_count += 1;
                    }
                    self.animating_rects.remove(&window_id);
                    if placed {
                        self.applied_state
                            .entry(window_id)
                            .or_insert_with(AppliedState::unset)
                            .rect = inset_rect;
                    }
                    applied_windows.insert(window_id);
                    self.applied_state
                        .entry(window_id)
                        .or_insert_with(AppliedState::unset)
                        .focused = is_focused;
                    continue;
                }

                // Scalar camera/workspace frames already supply their displayed geometry.
                let scalar_frame = self
                    .animation
                    .get_value(&crate::layout::AnimationTarget::WorkspaceX(output_id))
                    .is_some();
                let opening = !direct.contains(&window_id)
                    && self.begin_window_open(window_id, inset_rect, output_id);
                if !opening && !direct.contains(&window_id)
                    && prior.rect != Rect::new(0, 0, 0, 0)
                    && !scalar_frame
                    // Never animate to or from the parking area through the screen below.
                    && !((multi_display || pinned) && (prior.rect.loc.y >= park_y || inset_rect.loc.y >= park_y))
                    && self.queue_rect(window_id, prior.rect, inset_rect)
                {
                    applied_windows.insert(window_id);
                    self.applied_state
                        .entry(window_id)
                        .or_insert_with(AppliedState::unset)
                        .rect = inset_rect;
                    continue;
                }
                self.animating_rects.remove(&window_id);

                // Accumulate into the batch rather than calling SetWindowPos immediately.
                // The batch is committed atomically after the tile loop via
                // BeginDeferWindowPos / EndDeferWindowPos, eliminating the per-tile
                // render cascade that causes the visible startup stutter.
                batch_positions.push((
                    window_id.as_isize(),
                    inset_rect,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                    window_id,
                ));
                // Track as attempted for configure-throttle bookkeeping regardless of
                // whether the batch commit succeeds for this individual entry.
                applied_windows.insert(window_id);
            }

            // 5. Backdrop (DWMWA_SYSTEMBACKDROP_TYPE) — applied once per window
            //    when the effective backdrop value changes (e.g. after toggle_backdrop_cycle).
            //    `new_backdrop` was already computed above in the fast-path check.
            if prior.backdrop != new_backdrop {
                self.apply_backdrop_for_window(window_id.as_isize(), new_backdrop);
                self.applied_state
                    .entry(window_id)
                    .or_insert_with(AppliedState::unset)
                    .backdrop = new_backdrop;
            }

            // Update focus flag in cache.
            self.applied_state
                .entry(window_id)
                .or_insert_with(AppliedState::unset)
                .focused = is_focused;
        }

        // Item 3: skip Win32 call entirely when nothing changed (all cache hits).
        // This is the common case after the first apply and is already near-free.
        if !batch_positions.is_empty() {
            // Commit all accumulated positions atomically in a single render frame.
            // BeginDeferWindowPos / DeferWindowPos / EndDeferWindowPos ensures the
            // OS composites the new geometry for all tiles simultaneously, eliminating
            // the per-tile stutter visible on startup with 10+ windows.
            let batch_slice: Vec<(
                isize,
                Rect,
                windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
            )> = batch_positions
                .iter()
                .map(|(hwnd, rect, flags, _)| (*hwnd, *rect, *flags))
                .collect();
            self.applying_batch = true;
            let positioned = backend.set_window_positions_batched_with_results(&batch_slice);
            self.applying_batch = false;
            #[cfg(test)]
            {
                self.win32_call_count += 1;
            }

            // Post-batch cache updates: mark applied_state.rect, clear failure counters,
            // and paint title strips. We do this for all attempted entries regardless of
            // individual DeferWindowPos success — the batch either commits atomically or
            // falls back to one-by-one inside set_window_positions_batched.
            for (hwnd, inset_rect, _, window_id) in &batch_positions {
                if !positioned.contains(hwnd) {
                    if crate::window::source_placement_bound(*hwnd) {
                        continue;
                    }
                    let failures = self.failed_position.entry(*window_id).or_insert(0);
                    *failures = failures.saturating_add(1);
                    if *failures >= MAX_POSITION_FAILURES {
                        debug!(
                            "Auto-floating {} after {} consecutive positioning failures",
                            window_id, failures
                        );
                        windows_to_auto_float.push(*window_id);
                    }
                    continue;
                }
                self.applied_state
                    .entry(*window_id)
                    .or_insert_with(AppliedState::unset)
                    .rect = *inset_rect;
                // Clear any pending failure counter — the window is co-operating again.
                self.failed_position.remove(window_id);
                // Paint title strip in the DWM frame area when strip_frame is on.
                let is_focused = focused == Some(*window_id);
                let title = self
                    .tiled_windows
                    .get(window_id)
                    .map(|info| info.title.clone())
                    .unwrap_or_default();
                self.paint_title_for_tile(*hwnd, *inset_rect, &title, is_focused);
            }
        }

        // Mark configure_throttle as sent for every tile that had set_window_position called.
        // Populate cached_bounds while we're walking the workspace so LayoutElement::bounds()
        // returns the just-computed rect for any downstream observer (overlay rendering,
        // hit-testing, …).  In overview mode the position_map covers every
        // workspace's tiles, so we walk all workspaces; otherwise only the
        // active one is touched.
        if let Some(monitor) = self.monitors.get_mut(&output_id) {
            if overview_active {
                for ws in monitor.workspaces.values_mut() {
                    for col in ws.columns.iter_mut() {
                        for tile in col.tiles.iter_mut() {
                            if applied_windows.contains(&tile.window_id) {
                                tile.configure_throttle.mark_sent();
                            }
                            if let Some(&rect) = position_map.get(&tile.window_id) {
                                tile.cached_bounds = rect;
                            }
                            // See the non-overview pass below: a narrower request ends the
                            // window's word on its column's width.
                            if let Some(&want) = requested_tile_widths.get(&tile.window_id) {
                                if tile
                                    .observed_width
                                    .is_some_and(|observed| observed as i32 > want)
                                {
                                    tile.observed_width = None;
                                }
                            }
                        }
                    }
                }
            } else if let Some(workspace) = monitor.workspace_mut() {
                for col in workspace.columns.iter_mut() {
                    for tile in col.tiles.iter_mut() {
                        if applied_windows.contains(&tile.window_id) {
                            tile.configure_throttle.mark_sent();
                        }
                        // Update cached bounds from the position map (whether or not
                        // we actually issued a Win32 call this pass).
                        if let Some(&rect) = position_map.get(&tile.window_id) {
                            tile.cached_bounds = rect;
                        }
                        // A request narrower than the size the window chose for itself ends
                        // the window's word on its column (niri asks for the intent again,
                        // `scrolling.rs:1293-1300`); a wider one leaves it alone, because
                        // `Column::laid_out_width` already prefers the window's size.
                        if let Some(&want) = requested_tile_widths.get(&tile.window_id) {
                            if tile
                                .observed_width
                                .is_some_and(|observed| observed as i32 > want)
                            {
                                tile.observed_width = None;
                            }
                        }
                    }
                }
            }
        }

        // Auto-float any windows that exhausted their position-retry budget.
        // This must happen AFTER the apply loop so we don't mutate the workspace
        // mid-iteration. The window stays in `tiled_windows` (so it's still
        // tracked) but is removed from the column layout and added to floating.
        for wid in windows_to_auto_float {
            // It floats where it is, on the workspace it was tiled on.
            let workspace = self
                .monitors
                .get(&output_id)
                .map_or(0, |m| m.active_workspace);
            let rect = self
                .applied_state
                .get(&wid)
                .map(|s| s.rect)
                .filter(|r| r.size.w > 0 && r.size.h > 0)
                .or_else(|| self.tiled_windows.get(&wid).map(|w| w.bounds))
                .unwrap_or_else(|| Rect::new(0, 0, 800, 600));
            self.register_float(wid, output_id, workspace, rect);
            self.window_sizing.insert(wid, SizingMode::Normal);
            // Drop the failure counter so toggle-floating back to tiled can try again.
            self.failed_position.remove(&wid);
            if let Some(monitor) = self.monitors.get_mut(&output_id) {
                monitor.remove_window(wid);
            }
        }

        // Item 3: ensure sticky windows are always visible on this monitor.
        // Sticky windows are not part of any workspace column, so the regular
        // tile loop never shows them.  We call show_window unconditionally;
        // the backend ignores the call when the window is already visible.
        for &sticky_wid in &self.sticky_windows {
            let _ = backend.show_window(sticky_wid.as_isize(), true);
        }

        // Include cache-hit placements: an observed resize or DPI change can alter the
        // region without changing the requested layout. No GDI work for unchanged masks.
        for &window in position_map.keys() {
            self.sync_native_clip(window);
        }

        // The overlay layer draws the focus ring, the border and the shadow around the tiles
        // as they are now.
        self.refresh_decorations(
            output_id,
            &position_map,
            &draw_modes,
            work_rect,
            overview_active || self.transitions.workspace_active(output_id),
        );

        // Bring the focused window to the foreground if it changed since last layout.
        // A size-only apply leaves both native focus and last_activated untouched.
        // Only the focused monitor's focus drives Win32 activation.  The attempt is
        // made once per focus target (success or not): retrying a refused request on
        // every layout pass is what used to flood the log and fight the foreground lock.
        if activate_focus
            && !self.activation_suppressed
            && Some(output_id) == self.monitors.focused_id()
        {
            let current_focus = self.monitors.get(&output_id).and_then(|m| m.focus_window);
            if let Some(wid) = current_focus {
                if Some(wid) != self.last_activated {
                    self.activate_now(wid, backend);
                }
            }
        }
    }

    /// Ask Windows to make `wid` the foreground window and remember that we did.
    ///
    /// Called for every user-driven focus change (hotkeys, IPC) and, once per
    /// focus target, from the layout pass.  A refusal (foreground lock) is
    /// logged once here and never retried until the focus target changes again.
    fn activate_now(&mut self, wid: WindowId, backend: &BackendHandle) {
        // A focused overview EDIT owns native focus until the camera closes.
        if (self.is_overview() && self.thumbnail_overview.is_some())
            || self.activation_suppressed
            || self.source_is_held(wid)
            || self.edge_auto(wid)
        {
            return;
        }
        self.remember_action_focus(wid);
        // The focus layer may just have changed: a float cannot take the focus while it is
        // hidden under a fullscreen tile, and a tile that takes it puts the floats away.
        self.refresh_float_visibility_of_window(wid, backend);
        self.last_activated = Some(wid);
        match backend.activate_window(wid.as_isize()) {
            // Windows does not always raise EVENT_SYSTEM_FOREGROUND for a request it
            // accepted (or that was already satisfied): the live focus follows the
            // native query instead of waiting for a notice that may never come.
            Ok(()) => self.converge_live_focus(wid, backend),
            Err(e) => tracing::warn!(
                "Could not bring {} to the foreground: {} (not retrying until focus moves)",
                wid,
                e
            ),
        }
    }

    /// Mirror the OS foreground window into the engine's focus state.
    ///
    /// Called when Windows reports that `window_id` became the foreground
    /// window (the user clicked it, alt-tabbed to it, an app activated itself,
    /// or wiri's own activation request took effect).  The window already *is*
    /// the foreground window, so no activation of our own is issued - issuing
    /// one made wiri and apps with several top-level windows hand the focus
    /// back and forth forever.
    ///
    /// Returns `(column index, workspace id)` when the window is tiled, `None`
    /// for windows wiri does not manage.
    pub fn sync_os_foreground(
        &mut self,
        window_id: WindowId,
        backend: &BackendHandle,
    ) -> Option<(usize, i32)> {
        // A window that opened with `open-focused false` and was handed the focus by
        // Windows gives it back, once, within a moment of opening.
        if self.refuse_unwanted_focus(window_id, backend) {
            return None;
        }
        let previous = self.os_foreground;
        let result = self.follow_os_foreground(window_id, backend);
        // The focus layer follows the native foreground: floats leave or return with it.
        self.refresh_float_visibility_of_window(window_id, backend);
        // Do not wait for the separate hook-registry clear event: IPC and rules
        // must already see the foreground window as no longer asking for attention.
        if self.is_urgent(window_id) {
            self.set_window_urgent(window_id, false, backend);
        }
        // The rules that depend on the focus look at the two windows again.
        self.rules_after_focus_change(previous, window_id, backend);
        self.recent_foreground_changed(window_id, backend);
        result
    }

    /// [`Self::sync_os_foreground`] without the window rules.
    fn follow_os_foreground(
        &mut self,
        window_id: WindowId,
        backend: &BackendHandle,
    ) -> Option<(usize, i32)> {
        // Whatever the window is (tiled, floating, unmanaged), it is what the user is
        // looking at now.
        self.record_ipc_foreground(window_id);
        if let Some((output, _)) = self.pin_location(window_id) {
            self.monitors.set_focused(output);
            self.monitors.get_mut(&output).unwrap().set_focus(window_id);
            self.focus_layer = Some(FocusLayer::Tiling);
            self.last_activated = Some(window_id);
            self.apply_layout_for_monitor(output, backend);
            return None;
        }
        if self.floating_windows.contains(&window_id) {
            // niri's focus layers: a float the user selected is the floating layer.
            self.focus_layer = Some(FocusLayer::Floating);
            // The user is looking at a floating window: it goes to the top of the float stack.
            // Not a float of an inactive workspace that wiri itself hid: Windows reports it as
            // the foreground window when it picks a replacement for a window hidden a moment
            // ago (a workspace switch hides two floats; the second becomes the foreground), and
            // touching it would reorder the stack the user comes back to.
            let on_inactive_workspace = self.float_homes.get(&window_id).map_or(false, |home| {
                self.monitors
                    .get(&home.output)
                    .map_or(false, |m| m.active_workspace != home.workspace)
            });
            let hidden_by_wiri = !self
                .applied_state
                .get(&window_id)
                .map_or(true, |s| s.visible);
            // A float hidden under a fullscreen tile that the user asks for (Alt+Tab with
            // `hide-method "cloak"`) is the floating layer coming back, not a replacement
            // Windows picked for a window hidden a moment ago.
            let asked_for = self.float_reveal_requested(window_id);
            if !(on_inactive_workspace || (hidden_by_wiri && !asked_for)) {
                self.touch_float(window_id);
                self.remember_action_focus(window_id);
            }
            return None;
        }
        let (output_id, workspace_id, column_idx) = self.locate_window(window_id)?;
        // A tiled window that the OS reports as the foreground one is the tiling layer.
        self.focus_layer = Some(FocusLayer::Tiling);

        // A window on an inactive workspace that wiri itself hid is not the user asking
        // to go there: Windows reports it as the foreground window when it picks a
        // replacement for the window that was hidden a moment ago.  Following that report
        // would switch straight back and undo the workspace switch that hid it.
        let on_inactive_workspace = self
            .monitors
            .get(&output_id)
            .map_or(false, |m| m.active_workspace != workspace_id);
        let hidden_by_wiri = !self
            .applied_state
            .get(&window_id)
            .map_or(true, |s| s.visible);
        // A cloaked window is still in Alt+Tab and on the taskbar: once it has been hidden for
        // a moment, a report that it is the foreground window is the user asking for it, and
        // its workspace comes with it.  (A window hidden with SW_HIDE cannot be asked for.)
        let just_hidden = self
            .hidden_since
            .get(&window_id)
            .map_or(true, |t| t.elapsed() < Self::HIDE_GRACE);
        let inactive_tab = self
            .monitors
            .get(&output_id)
            .and_then(|m| m.workspaces.get(&workspace_id))
            .and_then(|ws| ws.columns.get(column_idx))
            .map_or(false, |col| {
                matches!(
                    col.display,
                    crate::layout::workspace::ColumnDisplay::Tabbed { .. }
                ) && col.active_window() != Some(window_id)
            });
        if inactive_tab && hidden_by_wiri && just_hidden {
            return None;
        }
        if on_inactive_workspace && hidden_by_wiri {
            debug!(
                "foreground report for window {} of workspace {}: just hidden {}, method {:?}",
                window_id.as_isize(),
                workspace_id,
                just_hidden,
                self.hide_method
            );
        }
        if on_inactive_workspace
            && hidden_by_wiri
            && (self.hide_method != crate::backend::cloak::HideMethod::Cloak || just_hidden)
        {
            return None;
        }

        self.remember_action_focus(window_id);

        // The OS is the authority on who is activated: remember it so the
        // layout pass does not try to "fix" the focus it just reported.
        self.last_activated = Some(window_id);

        let unchanged = self.monitors.focused_id() == Some(output_id)
            && self.monitors.get(&output_id).map_or(false, |m| {
                m.active_workspace == workspace_id
                    && m.focus_window == Some(window_id)
                    && m.focus_column == Some(column_idx)
            });
        if unchanged {
            // The tile (already the engine focus) just came to the top, perhaps over a
            // floating window: floats stay above the tiles.
            self.raise_floats(output_id);
            return Some((column_idx, workspace_id));
        }

        {
            let monitor = self.monitors.get_mut(&output_id)?;
            if monitor.active_workspace != workspace_id {
                monitor.switch_workspace(workspace_id);
            }
            monitor.set_focus(window_id);
        }
        self.monitors.set_focused(output_id);
        self.reveal_focused_column(output_id);
        self.apply_layout_for_monitor(output_id, backend);
        // The tile that just got the focus is on top now; floating windows stay above tiles.
        self.raise_floats(output_id);
        Some((column_idx, workspace_id))
    }

    /// Calculate window positions for a workspace.
    /// Supports per-column variable widths and overview zoom.
    ///
    /// Vertical space reserved by the existing tab-indicator placement adapter.
    fn vertical_tab_indicator_space(
        &self,
        column: &crate::layout::Column,
        cfg: &LayoutConfig,
        zoom: f64,
    ) -> i32 {
        use crate::config::TabPosition;
        use crate::layout::ColumnDisplay;
        let style = &cfg.effects.tab_indicator;
        if !matches!(column.display, ColumnDisplay::Tabbed { .. })
            || self.column_sizing_mode(column) != DrawMode::Inset
            || style.off
            || !style.place_within_column
            || (style.hide_when_single_tab && column.tiles.len() < 2)
            || !matches!(style.position, TabPosition::Top | TabPosition::Bottom)
        {
            return 0;
        }
        // The same projection `tabs::reserve_indicator` reserves with on the other sides.
        tabs::indicator_space(style, zoom, cfg.output_scale()) as i32
    }

    fn column_height_specs(
        &self,
        column: &crate::layout::Column,
        visible: &[usize],
        available: f64,
        gap: i32,
        cfg: &LayoutConfig,
        zoom: f64,
    ) -> Vec<rules::HeightSpec> {
        use crate::layout::ColumnDisplay;
        let tabbed = matches!(column.display, ColumnDisplay::Tabbed { .. });
        let height_scale = if zoom < 1.0 { zoom as f32 } else { 1.0 };
        let scaled = |px: u32| ((px as f32) * height_scale).round() as i32;
        let indicator = self.vertical_tab_indicator_space(column, cfg, zoom);
        let capacity = (available - indicator as f64).max(0.0).floor() as i32;
        // Allocation excludes inter-tile gaps; proportional requests use the
        // full inner view. Hidden tabs never consume an inter-tile gap.
        let proportion_view = available + gap as f64 * visible.len().saturating_sub(1) as f64;
        let requested = |tile: &crate::layout::Tile| {
            tile.preferred_height
                .map(|px| {
                    let height = scaled(px);
                    // Fixed requests fit the work area before individual limits.
                    // Presets retain their own requested extent.
                    if tile.height_preset_idx.is_none() && (tabbed || column.tiles.len() == 1) {
                        height.min(capacity)
                    } else {
                        height
                    }
                })
                .or_else(|| {
                    tile.height_proportion.map(|share| {
                        proportion_px(proportion_view, gap, share)
                            .saturating_sub(indicator)
                            .max(1)
                    })
                })
        };
        let shared = if tabbed {
            let owner = column.tiles.iter().find_map(&requested);
            let minimum = column
                .tiles
                .iter()
                .map(|tile| scaled(tile.min_height))
                .max()
                .unwrap_or(0)
                .min(capacity);
            Some(owner.unwrap_or(capacity).max(minimum))
        } else {
            None
        };
        visible
            .iter()
            .map(|&index| {
                if let Some(tile) = column.tiles.get(index) {
                    rules::HeightSpec {
                        // Allocation includes the indicator; placement removes it once.
                        fixed: shared
                            .or_else(|| requested(tile))
                            .map(|height| height.saturating_add(indicator)),
                        weight: tile.height_weight.max(0.1),
                        min: scaled(tile.min_height).saturating_add(indicator),
                        max: if tile.max_height == 0 {
                            0
                        } else {
                            scaled(tile.max_height).saturating_add(indicator)
                        },
                    }
                } else {
                    rules::HeightSpec {
                        fixed: None,
                        weight: 1.0,
                        min: 0,
                        max: 0,
                    }
                }
            })
            .collect()
    }

    /// Capture the pure layout before an infrequent height action. Hidden tabs
    /// can have different final limits, so project each tab in turn.
    fn tiled_column_rendered_heights(
        &self,
        output: OutputId,
        workspace: i32,
        column_index: usize,
    ) -> Option<Vec<i32>> {
        use crate::layout::ColumnDisplay;
        let monitor = self.monitors.get(&output)?;
        let cfg = self.effective_config_for_workspace(output, workspace);
        let workspace = monitor.workspaces.get(&workspace)?;
        let column = workspace.columns.get(column_index)?;
        let area = Self::precise_tiling_area(monitor, cfg);
        if matches!(column.display, ColumnDisplay::Tabbed { .. }) {
            let mut projection = workspace.clone();
            let mut heights = Vec::with_capacity(column.tiles.len());
            for (index, tile) in column.tiles.iter().enumerate() {
                projection.columns[column_index].display =
                    ColumnDisplay::Tabbed { active_tab: index };
                let positions = self.calculate_positions(&projection, area, cfg);
                heights.push(
                    positions
                        .iter()
                        .find(|(id, _)| *id == tile.window_id)?
                        .1
                        .size
                        .h as i32,
                );
            }
            Some(heights)
        } else {
            let positions = self.calculate_positions(workspace, area, cfg);
            column
                .tiles
                .iter()
                .map(|tile| {
                    positions
                        .iter()
                        .find(|(id, _)| *id == tile.window_id)
                        .map(|(_, rect)| rect.size.h as i32)
                })
                .collect()
        }
    }

    /// An auto target starts a new owner. Preserve apparent ratios and remove
    /// rule fallbacks along with the derived height metadata.
    fn prepare_tiled_height_owner(
        &mut self,
        output: OutputId,
        workspace: i32,
        column_index: usize,
        window: WindowId,
        rendered: &[i32],
    ) -> bool {
        let Some(column) = self
            .monitors
            .get_mut(&output)
            .and_then(|monitor| monitor.workspaces.get_mut(&workspace))
            .and_then(|workspace| workspace.columns.get_mut(column_index))
        else {
            return false;
        };
        let Some(index) = column.index_of(window) else {
            return false;
        };
        let tile = &column.tiles[index];
        if tile.preferred_height.is_some()
            || tile.height_proportion.is_some()
            || tile.height_preset_idx.is_some()
        {
            return true;
        }
        if rendered.len() != column.tiles.len() || rendered.is_empty() {
            return false;
        }
        let mut sorted = rendered.to_vec();
        sorted.sort_unstable();
        let median = sorted[sorted.len() / 2].max(1) as f32;
        let mut converted = Vec::with_capacity(column.tiles.len());
        for (tile, height) in column.tiles.iter_mut().zip(rendered) {
            tile.height_weight = (*height as f32 / median).max(0.1);
            tile.preferred_height = None;
            tile.height_proportion = None;
            tile.height_preset_idx = None;
            converted.push(tile.window_id);
        }
        for window in converted {
            self.rule_heights.remove(&window);
        }
        true
    }

    /// Backwards-compatible single-workspace path — equivalent to
    /// `calculate_positions_in_section(workspace, work_rect, 0, work_rect.size.h as i32, cfg)`.
    fn calculate_positions(
        &self,
        workspace: &crate::layout::workspace::Workspace,
        work_rect: impl Into<crate::layout::metrics::PhysicalWorkArea>,
        cfg: &LayoutConfig,
    ) -> Vec<(WindowId, Rect)> {
        let work_rect = work_rect.into();
        let section_height = work_rect.height;
        self.calculate_positions_in_section(workspace, work_rect, 0, section_height, cfg)
    }

    /// Item 5 — BStack layout: first column takes the left 50% of `work_rect`
    /// (full height), all remaining columns are stacked vertically in the right
    /// 50%, sharing that half equally.
    ///
    /// When there is only one column it occupies the full work area (same as
    /// Scrolling with a single window).  When the workspace is empty the
    /// function returns an empty vec.
    fn calculate_positions_bstack(
        &self,
        workspace: &crate::layout::workspace::Workspace,
        work_rect: Rect,
        cfg: &LayoutConfig,
    ) -> Vec<(WindowId, Rect)> {
        let mut positions = Vec::new();
        let num_columns = workspace.columns.len();
        let work_w = work_rect.size.w as i32;
        if num_columns == 0 || work_w <= 0 {
            return positions;
        }

        let work_h = work_rect.size.h as i32;
        // Leave one pixel for each side when both can fit.
        let gap = cfg.column_gap.clamp(0, (work_w - 2).max(0));

        // Main column: left half (or full width when there is only one column).
        let main_w = if num_columns == 1 {
            work_w
        } else {
            ((work_w - gap) / 2).max(1)
        };
        let stack_w = (work_w - main_w - gap).max(0);

        // --- Main column (index 0) ---
        {
            let main_col = &workspace.columns[0];
            let visible = main_col.visible_tile_indices();
            let n_vis = visible.len();
            if n_vis > 0 {
                let window_gap = cfg.window_gap;
                let total_gap = window_gap * (n_vis as i32 - 1).max(0);
                let tile_h = ((work_h - total_gap) / n_vis as i32).max(0);
                for (slot, &idx) in visible.iter().enumerate() {
                    if let Some(tile) = main_col.tiles.get(idx) {
                        let y = work_rect.loc.y + slot as i32 * (tile_h + window_gap);
                        let rect = Rect::new(work_rect.loc.x, y, main_w as u32, tile_h as u32);
                        positions.push((tile.window_id, rect));
                    }
                }
            }
        }

        if num_columns <= 1 || stack_w <= 0 {
            return positions;
        }

        // --- Stack columns (indices 1..) ---
        // Each column gets an equal vertical slice of the right half.
        let stack_x = work_rect.loc.x + main_w + gap;
        let stack_cols = num_columns - 1;
        let window_gap = cfg.window_gap;
        let total_col_gap = window_gap * (stack_cols as i32 - 1).max(0);
        let col_h = ((work_h - total_col_gap) / stack_cols as i32).max(0);

        for (col_slot, col) in workspace.columns[1..].iter().enumerate() {
            let col_top = work_rect.loc.y + col_slot as i32 * (col_h + window_gap);
            let visible = col.visible_tile_indices();
            let n_vis = visible.len();
            if n_vis == 0 {
                continue;
            }
            let tile_gap = cfg.window_gap;
            let total_tile_gap = tile_gap * (n_vis as i32 - 1).max(0);
            let tile_h = ((col_h - total_tile_gap) / n_vis as i32).max(0);
            for (slot, &idx) in visible.iter().enumerate() {
                if let Some(tile) = col.tiles.get(idx) {
                    let y = col_top + slot as i32 * (tile_h + tile_gap);
                    let rect = Rect::new(stack_x, y, stack_w as u32, tile_h as u32);
                    positions.push((tile.window_id, rect));
                }
            }
        }

        positions
    }

    // ---- Item 2: Spiral (golden-ratio recursive bisection) layout ----

    /// Spiral layout — recursive alternating horizontal/vertical bisection.
    ///
    /// Tile 0 takes the left half, tile 1 the top half of the remainder,
    /// tile 2 the left half of what's left, and so on.  The last tile always
    /// fills whatever rectangle remains so no space is wasted.
    ///
    /// All tiles across all columns are flattened into a single ordered list
    /// (column 0 tile 0, column 0 tile 1, …, column 1 tile 0, …) before
    /// bisection begins.
    fn calculate_positions_spiral(
        &self,
        workspace: &crate::layout::workspace::Workspace,
        work_rect: Rect,
    ) -> Vec<(WindowId, Rect)> {
        let mut positions = Vec::new();
        let tiles: Vec<WindowId> = workspace
            .columns
            .iter()
            .flat_map(|c| c.tiles.iter().map(|t| t.window_id))
            .collect();
        let n = tiles.len();
        if n == 0 {
            return positions;
        }

        let mut current_rect = work_rect;
        for (i, &wid) in tiles.iter().enumerate() {
            if i == n - 1 {
                // Last tile fills the remaining rect.
                positions.push((wid, current_rect));
                break;
            }
            // Alternate: even index → split horizontally (left/right),
            // odd index → split vertically (top/bottom).
            let (tile_rect, remainder) = if i % 2 == 0 {
                let split_w = (current_rect.size.w / 2).max(1);
                let tile_r = Rect::new(
                    current_rect.loc.x,
                    current_rect.loc.y,
                    split_w,
                    current_rect.size.h,
                );
                let rest = Rect::new(
                    current_rect.loc.x + split_w as i32,
                    current_rect.loc.y,
                    current_rect.size.w.saturating_sub(split_w),
                    current_rect.size.h,
                );
                (tile_r, rest)
            } else {
                let split_h = (current_rect.size.h / 2).max(1);
                let tile_r = Rect::new(
                    current_rect.loc.x,
                    current_rect.loc.y,
                    current_rect.size.w,
                    split_h,
                );
                let rest = Rect::new(
                    current_rect.loc.x,
                    current_rect.loc.y + split_h as i32,
                    current_rect.size.w,
                    current_rect.size.h.saturating_sub(split_h),
                );
                (tile_r, rest)
            };
            positions.push((wid, tile_rect));
            current_rect = remainder;
        }
        positions
    }

    /// Multi-workspace overview-aware position calculator.
    ///
    /// Renders one workspace's columns inside a vertical "section" that starts
    /// at `section_y_offset` (relative to `work_rect.loc.y`) and is
    /// `section_height` pixels tall (pre-zoom).  In normal mode the caller
    /// passes `section_y_offset = 0` and `section_height = work_rect.size.h`,
    /// which reproduces the original behaviour.  In overview mode the engine
    /// stacks sections vertically; each call computes positions for one
    /// workspace's slice.  `cfg` is the per-monitor effective `LayoutConfig`
    /// (see `effective_config`) so per-output overrides for gaps / widths /
    /// modes are honoured.
    fn calculate_positions_in_section(
        &self,
        workspace: &crate::layout::workspace::Workspace,
        work_rect: impl Into<crate::layout::metrics::PhysicalWorkArea>,
        section_y_offset: i32,
        section_height: impl Into<f64>,
        cfg: &LayoutConfig,
    ) -> Vec<(WindowId, Rect)> {
        self.calculate_positions_at_zoom(
            workspace,
            work_rect,
            section_y_offset,
            section_height,
            cfg,
            self.effective_zoom(),
        )
    }

    fn calculate_positions_at_zoom(
        &self,
        workspace: &crate::layout::workspace::Workspace,
        work_rect: impl Into<crate::layout::metrics::PhysicalWorkArea>,
        section_y_offset: i32,
        section_height: impl Into<f64>,
        cfg: &LayoutConfig,
        zoom: f64,
    ) -> Vec<(WindowId, Rect)> {
        let work_rect = work_rect.into();
        let section_height = section_height.into();
        let mut positions = Vec::new();
        let column_gap = cfg.column_gap;
        let window_gap = cfg.window_gap;
        let num_columns = workspace.columns.len();
        if num_columns == 0 {
            return positions;
        }

        // Item 4: use effective_zoom so auto_tile_zoom is consulted when no manual
        // overview is active.  Falls back to overview_zoom() when overview is on.

        let (explicit_widths, mut min_widths, mut max_widths) = Self::column_inputs(workspace);
        if cfg.projection_scale.is_some() {
            for (index, column) in workspace.columns.iter().enumerate() {
                if column.width_proportion.is_some()
                    && !column.maximized
                    && self.column_sizing_mode(column) == DrawMode::Inset
                {
                    // The cache already contains the constrained, rasterized
                    // logical request. Reapplying physical limits could invent
                    // an unrepresentable width between adjacent logical sizes.
                    min_widths[index] = 0;
                    max_widths[index] = 0;
                }
            }
        }
        let (col_widths, _) = Self::column_widths_with_limits(
            &explicit_widths,
            &min_widths,
            &max_widths,
            work_rect.width,
            column_gap,
            cfg,
        );
        // niri `Column::width` (scrolling.rs:4860-4875): a column is as wide as the widest
        // size its windows committed, not as wide as the layout asked for, and the
        // neighbours move with it rather than being re-divided (ScrollingSpace::update_window,
        // scrolling.rs:1287-1305).  A window that kept a size of its own therefore pushes
        // the columns to its right instead of lying over them.
        let col_widths: Vec<i32> = workspace
            .columns
            .iter()
            .zip(col_widths)
            .map(|(column, requested)| column.laid_out_width(requested))
            .collect();

        let mut col_x: Vec<i32> = Vec::with_capacity(num_columns);
        let mut x = 0i32;
        for (i, w) in col_widths.iter().enumerate() {
            col_x.push(x);
            if i < num_columns - 1 {
                x += w + column_gap;
            }
        }

        let total_content_width =
            col_x.last().copied().unwrap_or(0) + col_widths.last().copied().unwrap_or(0);

        let center_offset = if zoom < 1.0 && total_content_width > 0 {
            let scaled_total = (total_content_width as f64 * zoom) as i32;
            ((work_rect.width - scaled_total as f64) / 2.0).max(0.0) as i32
        } else {
            0
        };

        // In overview the per-workspace "section" already encodes vertical
        // positioning; in normal mode `section_y_offset == 0` and
        // `section_height == work_rect.size.h`, so nothing changes.
        let scaled_section_height = if zoom < 1.0 {
            section_height * zoom
        } else {
            section_height
        };

        for (col_idx, column) in workspace.columns.iter().enumerate() {
            let cw = col_widths[col_idx];
            let scaled_x = if zoom < 1.0 {
                center_offset + (col_x[col_idx] as f64 * zoom) as i32
            } else {
                col_x[col_idx] - workspace.scroll_offset.x
            };
            let screen_x = work_rect.loc.x + scaled_x;
            let scaled_w = (cw as f64 * zoom) as u32;

            // Columns scrolled out of view are NOT skipped here.  A window that
            // is left out of the layout keeps whatever position it last had -
            // usually on top of the visible tiles.  `apply_layout_for_monitor`
            // parks the fully-off-screen ones out of sight instead.

            if column.tiles.is_empty() {
                continue;
            }

            // In Tabbed mode only the active tile occupies the full column height.
            // In Stacked mode all tiles share the column height equally.
            let visible_indices = column.visible_tile_indices();
            let visible_count = visible_indices.len();
            if visible_count == 0 {
                continue;
            }

            // Effective per-section work height.  In normal mode this is
            // `work_rect.size.h`.  In overview it is the post-zoom section
            // height (so each workspace's section is rendered at the same
            // size, with a small inter-workspace gap drawn elsewhere).
            let work_height = if zoom < 1.0 {
                let padding = (scaled_section_height * 0.05).floor();
                (scaled_section_height - padding * 2.0).max(40.0)
            } else {
                section_height
            };

            let scaled_gap = if zoom < 1.0 {
                (window_gap as f64 * zoom) as i32
            } else {
                window_gap
            };
            let total_gap_height = scaled_gap * (visible_count as i32 - 1).max(0);
            let available_height = (work_height - total_gap_height as f64).max(0.0);
            // Per-tile heights honor `Tile.height_weight` so the keyboard
            // resize actions (`Action::GrowTileHeight` / `ShrinkTileHeight`)
            // can re-bias a column's vertical distribution; a tile whose window rule
            // asks for a height of its own keeps it and the others share the rest
            // (`default-window-height`), and `min-height` / `max-height` hold a tile.
            // In overview the pixel sizes are zoomed like the column.
            let specs = self.column_height_specs(
                column,
                &visible_indices,
                available_height,
                scaled_gap,
                cfg,
                zoom,
            );
            // The rounding the shares leave goes to the last tile, so that the column uses
            // the full available height exactly.
            let tile_heights: Vec<i32> = rules::distribute_heights(available_height, &specs);

            let y_centre_offset = if zoom < 1.0 {
                let total_used: i32 = tile_heights.iter().sum::<i32>()
                    + scaled_gap * (visible_count as i32 - 1).max(0);
                ((scaled_section_height - total_used as f64) / 2.0).max(0.0) as i32
            } else {
                0
            };

            let effective_gap = scaled_gap;
            let mut accumulated_y: i32 = 0;
            for (slot_idx, &tile_idx) in visible_indices.iter().enumerate() {
                if let Some(tile) = column.tiles.get(tile_idx) {
                    let window_height = tile_heights.get(slot_idx).copied().unwrap_or(0).max(0);
                    let base_y =
                        work_rect.loc.y + section_y_offset + y_centre_offset + accumulated_y;
                    let rect = Rect::new(screen_x, base_y, scaled_w, window_height as u32);
                    let rect = tabs::reserve_indicator(
                        rect,
                        column,
                        &cfg.effects.tab_indicator,
                        zoom,
                        cfg.output_scale(),
                        self.column_sizing_mode(column),
                    );
                    let rect = if zoom == 1.0 && self.column_sizing_mode(column) == DrawMode::Inset
                    {
                        self.resolved_window_geometry(
                            tile.window_id,
                            rect,
                            cfg,
                            self.rule_border_inset(tile.window_id, cfg),
                            true,
                        )
                        .tile
                    } else {
                        rect
                    };
                    positions.push((tile.window_id, rect));
                    accumulated_y += window_height + effective_gap;
                }
            }
        }
        positions
    }

    pub fn scroll(&mut self, direction: ScrollDirection, backend: &BackendHandle) {
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };

        let cfg = self.active_workspace_config(focused_output).clone();
        // Do scroll work, then apply layout
        {
            let monitor = match self.monitors.get_mut(&focused_output) {
                Some(m) => m,
                None => return,
            };
            let workspace = match monitor.workspace_mut() {
                Some(w) => w,
                None => return,
            };

            let amount = cfg.scroll_step;
            match direction {
                ScrollDirection::Left => {
                    workspace.scroll_offset.x = workspace.scroll_offset.x.saturating_sub(amount)
                }
                ScrollDirection::Right => {
                    workspace.scroll_offset.x = workspace.scroll_offset.x.saturating_add(amount)
                }
            }

            // We need view_width but can't access monitor while workspace is mutably borrowed.
            // Save the offset and clamp after releasing the borrow.
        }

        // Clamp scroll after releasing mutable borrow
        {
            let monitor = self.monitors.get_mut(&focused_output).unwrap();
            let view_width = Self::view_width_for_monitor(monitor, &cfg);
            let col_w = monitor
                .workspace()
                .map(|w| Self::workspace_default_width(w, view_width, &cfg))
                .unwrap_or_else(|| Self::effective_column_width(0, view_width, &cfg));
            if let Some(workspace) = monitor.workspace_mut() {
                workspace.clamp_scroll(col_w, cfg.column_gap, view_width);
            }
        }

        self.apply_layout_for_monitor(focused_output, backend);
    }

    /// Focus the window to the left. Returns the newly focused WindowId.
    pub fn focus_left(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::Left, backend)
    }

    /// Focus the window to the right. Returns the newly focused WindowId.
    pub fn focus_right(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::Right, backend)
    }

    /// Focus the window above. Returns the newly focused WindowId.
    pub fn focus_up(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::Up, backend)
    }

    /// Focus the window below. Returns the newly focused WindowId.
    pub fn focus_down(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::Down, backend)
    }

    /// Scroll workspace to make the focused column visible, then activate and re-apply layout
    fn scroll_to_focused_column(
        &mut self,
        focused_output: OutputId,
        backend: &BackendHandle,
    ) -> Option<WindowId> {
        // Steps 1-2: scroll the workspace to show the focused column.
        self.reveal_focused_column(focused_output);

        // Show a newly selected tab before attempting native activation.
        self.apply_layout_for_monitor(focused_output, backend);

        // Step 3: Activate the focused window
        let window_to_activate = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
            .filter(|wid| self.tiled_windows.contains_key(wid));

        if let Some(wid) = window_to_activate {
            self.activate_now(wid, backend);
        }

        self.monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
    }

    /// Switch to a specific workspace
    pub fn switch_workspace(&mut self, workspace_id: i32, backend: &BackendHandle) {
        if self.switch_workspace_in_overview(workspace_id, backend)
            || self.switch_workspace_composited(workspace_id, backend)
        {
            return;
        }
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };
        let already_there = self
            .monitors
            .get(&focused_output)
            .is_some_and(|m| m.active_workspace == workspace_id);
        // Holding Mod+2 repeats `focus-workspace 2`: a slide to it that is still playing is
        // left alone (the workspace is already the active one while it plays).
        if already_there && self.workspace_slide_playing(focused_output) {
            return;
        }

        // Resolve the slide animation direction BEFORE swapping workspaces.
        // niri convention: going to a higher-numbered (later) workspace, the
        // new content slides in from BELOW (start at +work_area_height,
        // end at 0); going to a lower-numbered workspace, it slides in from
        // ABOVE (start at -work_area_height).  When animations are disabled
        // or this is the same workspace we skip the call (no-op).
        let (prev_ws_id, work_area_h, moves_down) = self
            .monitors
            .get(&focused_output)
            .map(|m| {
                let from = m.workspace_number_of(m.active_workspace);
                let to = m.workspace_number_of(workspace_id);
                (
                    m.active_workspace,
                    m.work_area.size.h as i32,
                    to.unwrap_or(i32::MAX) > from.unwrap_or(0),
                )
            })
            .unwrap_or((workspace_id, 0, false));
        let want_slide = self.animation.is_enabled()
            && self
                .full_config
                .as_ref()
                .map(|c| c.animations.workspace_transition)
                .unwrap_or(true)
            && prev_ws_id != workspace_id
            && work_area_h > 0;

        // Get current workspace windows to hide
        let current_windows: Vec<WindowId> = self
            .monitors
            .get(&focused_output)
            .map(|m| {
                m.workspace()
                    .map(|w| {
                        w.columns
                            .iter()
                            .flat_map(|c| c.tiles.iter().map(|t| t.window_id))
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .unwrap_or_default();

        // Switch workspace
        let unified_camera = self
            .unified_grid_for(focused_output)
            .then(|| self.camera_offset(focused_output));
        if unified_camera.is_some() {
            // wiri `unified-grid`: every row shares one horizontal camera, so the row
            // change carries x across and lands on the column under its anchor.
            self.unified_switch_workspace(focused_output, workspace_id);
        } else if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            monitor.switch_workspace(workspace_id);
        }
        // An empty workspace in the middle disappears once the user has left it (niri).
        self.maintain_empty_workspace(focused_output);

        // Hide old workspace windows, show new ones.  Focusing the workspace the user is on
        // has no old windows: hiding them here and showing them again below made every window
        // flicker (about 25 times a second while Mod+number was held).
        // Item 3: skip sticky windows — they remain visible across workspace switches.
        let current_windows = if already_there {
            Vec::new()
        } else {
            current_windows
        };
        for wid in current_windows {
            if self.edge_auto(wid) || self.sticky_windows.contains(&wid) {
                continue; // Keep taskbar access to minimized tiles.
            }
            let _ = backend.show_window(wid.as_isize(), false);
            // Remember that wiri hid it, and when: see `sync_os_foreground`.
            self.note_hidden(wid);
        }

        let remembered_float = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.workspace())
            .and_then(|ws| ws.active_float)
            .filter(|window| {
                self.float_location(*window) == Some((focused_output, workspace_id))
                    && !self.minimized.contains_key(window)
            });
        if let Some(window) = remembered_float {
            if let Some(monitor) = self.monitors.get_mut(&focused_output) {
                monitor.focus_window = Some(window);
                monitor.focus_column = None;
            }
        }

        let mut shown: Vec<WindowId> = Vec::new();
        if let Some(monitor) = self.monitors.get(&focused_output) {
            if let Some(workspace) = monitor.workspace() {
                for col in &workspace.columns {
                    for tile in &col.tiles {
                        if self.edge_auto(tile.window_id) {
                            continue;
                        }
                        let _ = backend.show_window(tile.window_id.as_isize(), true);
                        shown.push(tile.window_id);
                    }
                }
            }
        }
        for wid in shown {
            self.applied_state
                .entry(wid)
                .or_insert_with(AppliedState::unset)
                .visible = true;
        }

        // Kick off the workspace-slide animation now that the engine has
        // settled on the incoming workspace.  Layout passes consult
        // `workspace_slide_offset(oid)` and bias every tile's Y position by
        // the returned value, producing the slide in/out effect.
        if want_slide {
            let from_offset = if moves_down {
                work_area_h as f64
            } else {
                -(work_area_h as f64)
            };
            // duration_ms = 0 → use the AnimationManager's default duration.
            self.animation
                .start_workspace_slide(focused_output, from_offset, 0.0, 0);
        }

        // Unified mode keeps the shared camera across the row change: the x-matched
        // column is already under it, and the slide animates only vertically. Niri's
        // per-row camera still reveals the new row's own focus.
        if let Some(camera) = unified_camera {
            self.set_camera_offset(focused_output, camera);
        } else {
            self.reveal_focused_column(focused_output);
        }
        self.apply_layout_for_monitor(focused_output, backend);

        // Activate the focused window on the new workspace
        let window_to_activate = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
            .filter(|wid| self.tiled_windows.contains_key(wid));

        if let Some(wid) = window_to_activate {
            self.activate_now(wid, backend);
        }
        // Activating a tile brings it above the floating windows of the workspace.
        self.raise_floats(focused_output);
    }

    /// Move the focused column one place left or right (niri `move-column-left`
    /// / `move-column-right`): it swaps places with its neighbour, taking all
    /// its stacked tiles along.  Moving a window *into* the neighbouring column
    /// is `consume-window-into-column`, a separate action.  At the edge of the
    /// strip this does nothing.
    pub fn move_column(&mut self, direction: ScrollDirection, backend: &BackendHandle) {
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };

        let new_col = {
            let monitor = match self.monitors.get_mut(&focused_output) {
                Some(m) => m,
                None => return,
            };
            let focus_col = match monitor.focus_column {
                Some(c) => c,
                None => return,
            };
            let delta = match direction {
                ScrollDirection::Left => -1,
                ScrollDirection::Right => 1,
            };
            let workspace = match monitor.workspace_mut() {
                Some(w) => w,
                None => return,
            };
            match workspace.move_column_by(focus_col, delta) {
                Some(col) => col,
                None => return,
            }
        };

        // The focused tile moved with its column; only its index changed.
        if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            monitor.focus_column = Some(new_col);
        }
        self.reveal_focused_column(focused_output);
        self.apply_layout_for_monitor(focused_output, backend);
    }

    // =========================================================================
    // Which window does an action act on?
    //
    // The window the user is looking at: the OS foreground window (or the
    // application window that owns it), floating windows included.  The engine's
    // own idea of the focus is only the fallback, for when the foreground is the
    // desktop, the taskbar or wiri itself.
    // =========================================================================

    /// The managed window that `foreground` (a window, or a dialog/popup it is
    /// owned by) belongs to.
    pub fn managed_window_for(&self, foreground: isize, root_owner: isize) -> Option<WindowId> {
        [foreground, root_owner]
            .into_iter()
            .map(WindowId::new)
            .find(|wid| self.tiled_windows.contains_key(wid) && !self.source_is_held(*wid))
    }

    /// Resolve a managed foreground window (including its owned dialogs), with
    /// the usual engine-state fallback, without synchronizing or moving focus.
    /// Urgency changes must not activate a window or alter remembered selection.
    pub fn window_for_non_focusing_action(
        &self,
        foreground: Option<ForegroundWindow>,
    ) -> Option<WindowId> {
        foreground
            .and_then(|fg| self.managed_window_for(fg.hwnd, fg.root_owner))
            .filter(|id| !self.parked(*id))
            .or_else(|| self.state_target().map(|target| target.window))
    }

    /// The target the engine's own state points at: the floating window the OS last
    /// reported as the foreground one, else the focused tile, else the topmost
    /// floating window.  This is what an action acts on when it cannot ask the OS.
    pub fn state_target(&self) -> Option<ActionTarget> {
        if let Some(wid) = self.os_foreground.filter(|w| {
            self.floating_windows.contains(w)
                && self.tiled_windows.contains_key(w)
                && !self.parked(*w)
        }) {
            return Some(ActionTarget::float(wid));
        }
        if let Some(wid) = self
            .monitors
            .focused()
            .and_then(|m| m.focus_window)
            .filter(|w| self.tiled_windows.contains_key(w) && !self.parked(*w))
        {
            return Some(if self.floating_windows.contains(&wid) {
                ActionTarget::float(wid)
            } else {
                ActionTarget::tile(wid)
            });
        }
        self.floating_windows
            .iter()
            .filter(|w| {
                self.tiled_windows.contains_key(*w)
                    && !self.minimized.contains_key(*w)
                    && !self.parked(**w)
            })
            .max_by_key(|w| self.float_homes.get(*w).map_or(0, |h| h.seq))
            .map(|w| ActionTarget::float(*w))
    }

    /// Resolve the window an action acts on from the OS foreground window and, when
    /// it is a tile, make it the engine's focus (the OS already has it activated, so
    /// no activation request is sent).  `strict` refuses to guess when the
    /// foreground is an ordinary window wiri does not manage (the Start menu, an
    /// elevated program): closing a background tile then would be a surprise.
    /// Otherwise, and when the foreground is the desktop, the taskbar or wiri
    /// itself, the engine's own focus decides.
    pub fn resolve_action_target_for(
        &mut self,
        foreground: Option<ForegroundWindow>,
        strict: bool,
        backend: &BackendHandle,
    ) -> Option<ActionTarget> {
        if let Some(fg) = foreground {
            if let Some(wid) = self.managed_window_for(fg.hwnd, fg.root_owner) {
                if self.parked(wid) {
                    return None;
                }
                if self.floating_windows.contains(&wid) {
                    self.record_ipc_foreground(wid);
                    self.touch_float(wid);
                    return Some(ActionTarget {
                        window: wid,
                        floating: true,
                        focus_hwnd: fg.hwnd,
                    });
                }
                self.sync_os_foreground(wid, backend);
                if self.locate_window(wid).is_some() || self.is_pinned(wid) {
                    return Some(ActionTarget {
                        window: wid,
                        floating: false,
                        focus_hwnd: fg.hwnd,
                    });
                }
                // Managed, but not in any strip right now (it is minimized): the
                // engine's focus decides.
            } else if strict && !fg.ignorable {
                return None;
            }
        }
        self.state_target()
    }

    /// [`Self::resolve_action_target_for`] for the real OS foreground window.
    pub fn resolve_action_target(&mut self, backend: &BackendHandle) -> Option<ActionTarget> {
        self.resolve_action_target_for(query_foreground(), false, backend)
    }

    /// Like [`Self::resolve_action_target`], but `None` when an unmanaged window has
    /// the focus.  For actions that destroy something (`close-window`).
    pub fn resolve_action_target_strict(
        &mut self,
        backend: &BackendHandle,
    ) -> Option<ActionTarget> {
        self.resolve_action_target_for(query_foreground(), true, backend)
    }

    // =========================================================================
    // Floating windows: they belong to a workspace, stay above the tiles and
    // remember where they were
    // =========================================================================

    /// The (monitor, workspace) a floating window lives on.  A float without
    /// bookkeeping (it predates it, or a test filled the set directly) lives on the
    /// focused monitor's active workspace.
    fn float_location(&self, window_id: WindowId) -> Option<(OutputId, i32)> {
        if !self.floating_windows.contains(&window_id) {
            return None;
        }
        if let Some(home) = self.float_homes.get(&window_id) {
            return Some((home.output, home.workspace));
        }
        let output = self.monitors.focused_id()?;
        let workspace = self.monitors.get(&output)?.active_workspace;
        Some((output, workspace))
    }

    fn next_float_seq(&mut self) -> u64 {
        self.float_seq += 1;
        self.float_seq
    }

    /// Put `window_id` on top of the float stack (the user just looked at it).
    fn touch_float(&mut self, window_id: WindowId) {
        let seq = self.next_float_seq();
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            home.seq = seq;
        }
    }

    /// Start tracking `window_id` as a floating window of `workspace` on `output`.
    fn register_float(
        &mut self,
        window_id: WindowId,
        output: OutputId,
        workspace: i32,
        rect: Rect,
    ) {
        self.edge_minimums.remove(&window_id);
        if matches!(
            self.edge_states.remove(&window_id),
            Some(EdgeState::Minimizing | EdgeState::Auto)
        ) {
            BackendHandle::restore_edge_window(window_id.as_isize());
        }
        let seq = self.next_float_seq();
        self.floating_windows.insert(window_id);
        self.float_homes.insert(
            window_id,
            FloatHome {
                output,
                workspace,
                rect,
                position_history: super::floating_position::PositionHistory::new(
                    rect,
                    self.tiled_windows.get(&window_id).map(|info| info.bounds),
                ),
                order: seq,
                seq,
                width_preset_idx: None,
                width_preset_list: Vec::new(),
                height_preset_idx: None,
                height_preset_list: Vec::new(),
            },
        );
    }

    /// Where a window floats the first time: its own size (at most 90 percent of
    /// the work area), centred on the monitor.
    fn initial_float_rect(&self, window_id: WindowId, output_id: OutputId) -> Rect {
        let work = self
            .monitors
            .get(&output_id)
            .map(|m| m.work_area)
            .unwrap_or_else(|| Rect::new(0, 0, 1280, 720));
        let own = self
            .original_bounds
            .get(&window_id)
            .copied()
            .or_else(|| self.tiled_windows.get(&window_id).map(|w| w.bounds))
            .unwrap_or_else(|| Rect::new(0, 0, work.size.w * 6 / 10, work.size.h * 6 / 10));
        let max_w = (work.size.w * 9 / 10).max(1);
        let max_h = (work.size.h * 9 / 10).max(1);
        let w = own.size.w.clamp(240u32.min(max_w), max_w);
        let h = own.size.h.clamp(160u32.min(max_h), max_h);
        Rect::new(
            work.loc.x + (work.size.w as i32 - w as i32) / 2,
            work.loc.y + (work.size.h as i32 - h as i32) / 2,
            w,
            h,
        )
    }

    /// `rect` moved (and shrunk, when it is larger) so that it lies inside `work`.
    fn fit_rect_into(rect: Rect, work: Rect) -> Rect {
        let w = rect.size.w.min(work.size.w).max(1);
        let h = rect.size.h.min(work.size.h).max(1);
        let x = rect
            .loc
            .x
            .clamp(work.loc.x, work.loc.x + work.size.w as i32 - w as i32);
        let y = rect
            .loc
            .y
            .clamp(work.loc.y, work.loc.y + work.size.h as i32 - h as i32);
        Rect::new(x, y, w, h)
    }

    /// The rectangle a window occupies on screen right now (its visible frame),
    /// when it can be read: not for a minimized or hidden window, nor for one that
    /// is gone.
    fn live_window_rect(window_id: WindowId) -> Option<Rect> {
        use windows::Win32::Foundation::{HWND, RECT};
        use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsWindow};
        let hwnd = HWND(window_id.as_isize() as *mut std::ffi::c_void);
        unsafe {
            if !IsWindow(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return None;
            }
            let mut r = RECT::default();
            let framed = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut r as *mut _ as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok();
            if !framed && GetWindowRect(hwnd, &mut r).is_err() {
                return None;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 || r.left <= -30000 {
                return None;
            }
            Some(Rect::new(r.left, r.top, w as u32, h as u32))
        }
    }

    /// Where a floating window is now: on screen if that can be read, else where
    /// wiri last put it.
    fn float_rect_of(&self, window_id: WindowId) -> Option<Rect> {
        Self::live_window_rect(window_id)
            .or_else(|| self.float_homes.get(&window_id).map(|h| h.rect))
    }

    /// Native observations and requested positions are separate: reading the HWND
    /// again can still see the previous asynchronous SetWindowPos. Only a changed
    /// backend observation replaces the requested home used by consecutive actions.
    fn float_action_rect(&mut self, window_id: WindowId, backend: &BackendHandle) -> Option<Rect> {
        let observed = backend
            .get_window(window_id.as_isize())
            .map(|info| info.bounds);
        let native = Self::live_window_rect(window_id);
        let home = self.float_homes.get_mut(&window_id)?;
        if let Some(observed) = home.position_history.reconcile(home.rect, observed, native) {
            self.update_window_bounds(window_id, observed);
        }
        self.float_homes.get(&window_id).map(|home| home.rect)
    }

    /// Show the floating windows of the active workspace of `output_id` and hide
    /// the ones of its other workspaces.  Part of every layout pass, next to the
    /// same job for tiles: a floating window is not left behind on screen when its
    /// workspace is left.  The floats of the active workspace are hidden too while
    /// niri would not draw them: the active window is a fullscreen tile and the
    /// floating layer is not active (`float_layer.rs`).
    fn reconcile_floats(&mut self, output_id: OutputId, backend: &BackendHandle) {
        let Some(active) = self.monitors.get(&output_id).map(|m| m.active_workspace) else {
            return;
        };
        let layer_hidden = self.floats_hidden_by_fullscreen(output_id);
        let mut to_hide: Vec<WindowId> = Vec::new();
        let mut to_show: Vec<WindowId> = Vec::new();
        for (wid, home) in &self.float_homes {
            if home.output != output_id
                || self.sticky_windows.contains(wid)
                || self.minimized.contains_key(wid)
                || self.transitions.retained(*wid)
            {
                continue;
            }
            if home.workspace == active && !layer_hidden && !self.parked(*wid) {
                to_show.push(*wid);
            } else {
                to_hide.push(*wid);
            }
        }
        for wid in to_hide {
            // Authoritative, like for tiles: the shell may re-show a hidden window.
            let _ = backend.show_window(wid.as_isize(), false);
            self.note_hidden(wid);
        }
        let mut newly_shown = false;
        for wid in to_show {
            let visible = self.applied_state.get(&wid).map_or(false, |s| s.visible);
            if !visible {
                let _ = backend.show_window(wid.as_isize(), true);
                self.applied_state
                    .entry(wid)
                    .or_insert_with(AppliedState::unset)
                    .visible = true;
                newly_shown = true;
            }
        }
        if newly_shown {
            self.raise_floats(output_id);
        }
    }

    /// Take a tiled window out of its column and float it, where it floated last
    /// time (or, the first time, at its own size in the middle of the work area).
    fn float_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
        let Some((output, workspace, _)) = self.locate_window(window_id) else {
            return;
        };
        // A fullscreen or maximized tile that floats is neither any more (niri: they cannot be
        // floating), and its column gets its width back.
        let restored_from = self.restore_to_floating.get(&window_id).copied();
        self.leave_sizing_states(window_id, false, backend);
        let work = self
            .monitors
            .get(&output)
            .map(|m| (m.work_area, m.scale_factor));
        // niri keeps a float's position as a fraction of its workspace's working area
        // (floating.rs:543, scale_by_working_area at floating.rs:115-124): a window that left
        // the floating layer on another output or work area comes back at the same fraction.
        let remembered = self
            .float_memory
            .get(&window_id)
            .copied()
            .map(|remembered| match (restored_from, work) {
                (Some(from), Some((to, _))) => {
                    super::floating_position::rescale_position(remembered, from, to)
                }
                _ => remembered,
            });
        let rect = match (remembered, work) {
            (Some(remembered), Some((work, scale))) => {
                super::floating_position::clamp_visible(remembered, work, scale)
            }
            (Some(remembered), None) => remembered,
            _ => self.first_float_position(
                window_id,
                output,
                self.initial_float_rect(window_id, output),
            ),
        };
        if let Some(monitor) = self.monitors.get_mut(&output) {
            monitor.remove_window(window_id);
            // The tile memory must not keep pointing at a window that now floats:
            // otherwise returning to this workspace falls back to the bounded MRU
            // ring (and finally to the first tile) instead of the last tile.
            let next_tile = monitor.focus_window;
            if let Some(workspace) = monitor.workspaces.get_mut(&workspace) {
                if workspace.active_window == Some(window_id) {
                    let replacement = next_tile.or_else(|| {
                        workspace.columns.iter().find_map(|column| {
                            column
                                .active_window
                                .filter(|window| column.index_of(*window).is_some())
                                .or_else(|| column.tiles.first().map(|tile| tile.window_id))
                        })
                    });
                    workspace.active_window = replacement
                        .filter(|window| workspace.find_window_column(*window).is_some());
                }
            }
        }
        self.window_sizing.insert(window_id, SizingMode::Normal);
        self.register_float(window_id, output, workspace, rect);
        // The window just floated keeps the keyboard focus (as in niri).  The layout pass
        // would hand the foreground to the next tile, which then also takes the next
        // toggle-floating; pretend that tile is already activated.
        if self.os_foreground == Some(window_id) {
            // Conversion preserves native focus without another foreground event.
            // Remember the new layer now, including for floating-only workspaces.
            // niri: the floating space becomes the active one (workspace.rs:1465-1467).
            self.focus_layer = Some(FocusLayer::Floating);
            self.remember_action_focus(window_id);
            self.last_activated = self.monitors.get(&output).and_then(|m| m.focus_window);
        }
        let on_active_workspace = self
            .monitors
            .get(&output)
            .map_or(false, |m| m.active_workspace == workspace);
        if on_active_workspace {
            // No SWP_NOZORDER: it comes to the top, above the tiles.
            let _ = backend.set_window_position(
                window_id.as_isize(),
                rect,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        // The layout cache must forget the tile rectangle it holds: when the window is tiled
        // again the layout pass would find that rectangle "already applied" and leave the window
        // where it floats.
        let was_visible = self
            .applied_state
            .get(&window_id)
            .map_or(false, |s| s.visible);
        let mut cached = AppliedState::unset();
        cached.visible = on_active_workspace || was_visible;
        self.applied_state.insert(window_id, cached);
        info!("Floating window {:?} at {:?}", window_id, rect);
        self.maintain_empty_workspace(output);
        self.apply_layout_for_monitor(output, backend);
        self.rules_after_float_change(window_id, backend);
    }

    /// Put a floating window back into the strip of the workspace it belongs to,
    /// and remember where it floated.
    fn unfloat_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
        self.unfloat_window_with(window_id, true, true, backend);
    }

    /// [`Self::unfloat_window`] with niri's activation choice (workspace.rs:1420,1433-1443:
    /// the tile becomes the active one only when the target was the active window) and,
    /// for callers that go on to change the window's sizing state at once, without the
    /// layout pass in between (it would place the tile once before its real rectangle).
    pub(super) fn unfloat_window_with(
        &mut self,
        window_id: WindowId,
        activate: bool,
        layout: bool,
        backend: &BackendHandle,
    ) {
        let Some((output, workspace)) = self.float_location(window_id) else {
            return;
        };
        if let Some(rect) = self.float_action_rect(window_id, backend) {
            self.float_memory.insert(window_id, rect);
        }
        self.detach_scratchpad(window_id);
        self.float_homes.remove(&window_id);
        self.floating_windows.remove(&window_id);
        if let Some(ws) = self
            .monitors
            .get_mut(&output)
            .and_then(|m| m.workspaces.get_mut(&workspace))
        {
            if ws.active_float == Some(window_id) {
                ws.active_float = None;
            }
        }
        self.window_sizing.insert(window_id, SizingMode::Normal);
        // Whatever the layout cache knows about the window is stale: it was moved around as a
        // float.  The next layout pass places it from scratch.
        self.applied_state.remove(&window_id);
        let destination_workspace = self.monitors.get(&output).map(|monitor| {
            if monitor.workspaces.contains_key(&workspace) {
                workspace
            } else {
                monitor.active_workspace
            }
        });
        let cfg = destination_workspace
            .map(|id| self.effective_config_for_workspace(output, id))
            .unwrap_or(&self.config);
        let width_hint = if cfg.column_width_mode == ColumnWidthMode::Fixed {
            Some(cfg.column_width)
        } else {
            None
        };
        let Some(monitor) = self.monitors.get_mut(&output) else {
            return;
        };
        let workspace = if monitor.workspaces.contains_key(&workspace) {
            workspace
        } else {
            monitor.active_workspace
        };
        let strip = monitor
            .workspaces
            .entry(workspace)
            .or_insert_with(crate::layout::Workspace::new);
        let previous_active = strip
            .active_window
            .filter(|window| strip.find_window_column(*window).is_some());
        let column = strip.insert_window_after_active(window_id, width_hint);
        if !activate {
            // The new column sits right of the active one but does not take the focus
            // (niri workspace.rs:1433-1440 passes `target_is_active` as `activate`).
            if let Some(previous) = previous_active {
                strip.active_window = Some(previous);
            }
        }
        let on_active_workspace = monitor.active_workspace == workspace;
        if activate && on_active_workspace {
            monitor.focus_column = Some(column);
            monitor.focus_window = Some(window_id);
            monitor.focus_ring.push(window_id);
        } else if let (true, Some(focused)) = (on_active_workspace, monitor.focus_window) {
            // The columns right of the new one moved: keep the index in step.
            monitor.focus_column = monitor
                .workspaces
                .get(&workspace)
                .and_then(|strip| strip.find_window_column(focused))
                .or(monitor.focus_column);
        }
        if activate && on_active_workspace {
            // niri workspace.rs:1441-1443: the scrolling space is the active one now.
            self.focus_layer = Some(FocusLayer::Tiling);
        }
        info!("Un-floating window {:?}", window_id);
        self.rules_after_float_change(window_id, backend);
        self.apply_new_column_policy(window_id);
        self.sync_min_widths();
        self.maintain_empty_workspace(output);
        if layout {
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    /// Float `window_id` if it is tiled, tile it if it floats.
    pub fn toggle_floating_for(&mut self, window_id: WindowId, backend: &BackendHandle) {
        if !self.tiled_windows.contains_key(&window_id) {
            return;
        }
        if self.floating_windows.contains(&window_id) {
            self.unfloat_window(window_id, backend);
        } else {
            self.float_window(window_id, backend);
        }
    }

    /// Toggle floating for the window the engine's own state points at (see
    /// [`Self::state_target`]).  The hotkey path resolves the OS foreground window
    /// first and calls [`Self::toggle_floating_for`].
    pub fn toggle_floating(&mut self, backend: &BackendHandle) {
        if let Some(target) = self.state_target() {
            self.toggle_floating_for(target.window, backend);
        }
    }

    /// Set the rectangle of a floating window (kept on its monitor's work area).
    fn place_float(&mut self, window_id: WindowId, rect: Rect, backend: &BackendHandle) {
        self.place_float_rect(window_id, rect, false, backend);
    }

    fn place_float_rect(
        &mut self,
        window_id: WindowId,
        rect: Rect,
        partial: bool,
        backend: &BackendHandle,
    ) {
        if self.native_move_resize_active(window_id) {
            return;
        }
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        // Native and rule bounds hold a float too, without a Wiri tile border.
        let limits = self.effective_window_limits(window_id);
        let (w, h) = limits.clamp(rect.size.w, rect.size.h);
        let rect = Rect::new(rect.loc.x, rect.loc.y, w, h);
        let rect = match self
            .monitors
            .get(&output)
            .map(|m| (m.work_area, m.scale_factor))
        {
            Some((work, scale)) if partial => {
                super::floating_position::clamp_visible(rect, work, scale)
            }
            Some((work, _)) => native_bounds::fit_float_rect(rect, work, limits),
            None => rect,
        };
        let _ = backend.set_window_position(
            window_id.as_isize(),
            rect,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
        );
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            if home.rect.size.w != rect.size.w {
                home.width_preset_idx = None;
            }
            if home.rect.size.h != rect.size.h {
                home.height_preset_idx = None;
            }
            home.rect = rect;
            home.position_history.submit(rect);
        }
        self.float_memory.insert(window_id, rect);
        self.sync_native_clip(window_id);
    }

    /// IPC-only niri positioning, without focusing or changing the target's layer.
    /// `moving` is snapshotted before taking the engine lock by the native adapter.
    pub fn move_floating_window(
        &mut self,
        id: Option<WindowId>,
        x: crate::ipc::PositionChange,
        y: crate::ipc::PositionChange,
        moving: Option<WindowId>,
        backend: &BackendHandle,
    ) -> Result<(), String> {
        if !x.is_finite() || !y.is_finite() {
            return Err("position must be finite".into());
        }
        if id.is_some_and(|id| !self.tiled_windows.contains_key(&id)) {
            return Err("no managed window with this id".into());
        }
        if super::floating_position::blocked_by_move(id, moving) {
            return Ok(());
        }
        let Some(window) = id.or_else(|| self.state_target().map(|target| target.window)) else {
            return Ok(());
        };
        if self.native_move_resize_active(window) {
            return Ok(());
        }
        let _ = self.float_action_rect(window, backend);
        let floating = self
            .float_homes
            .get(&window)
            .map(|home| (home.output, home.rect));
        let output = floating
            .map(|home| home.0)
            .or_else(|| self.locate_window(window).map(|(output, _, _)| output));
        let Some(monitor) = output.and_then(|output| self.monitors.get(&output)) else {
            return Ok(());
        };
        let (work, scale) = (monitor.work_area, monitor.scale_factor);
        let output = monitor.output_id;
        let rect = if let Some(home) = floating {
            home.1
        } else if let Some(remembered) = self.float_memory.get(&window).copied() {
            // The stored position is a fraction of the working area it is used in (niri
            // floating.rs:115-124, workspace.rs:1541): a fullscreen or maximized tile that
            // came from the floating layer on another work area is adjusted from there.
            match self.restore_to_floating.get(&window) {
                Some(from) => super::floating_position::rescale_position(remembered, *from, work),
                None => remembered,
            }
        } else {
            let initial = self.initial_float_rect(window, output);
            if self
                .window_policy(window)
                .default_floating_position
                .is_some()
            {
                self.first_float_position(window, output, initial)
            } else if x.is_absolute() && y.is_absolute() {
                initial
            } else {
                // Without stored/default position, both axes must be absolute.
                return Ok(());
            }
        };
        let rect = super::floating_position::resolve(rect, work, scale, x, y)
            .ok_or("position must be finite")?;
        if floating.is_some() {
            self.place_float_rect(window, rect, true, backend);
        } else {
            self.float_memory.insert(window, rect);
            // The new position is relative to this work area.
            if let Some(from) = self.restore_to_floating.get_mut(&window) {
                *from = work;
            }
        }
        Ok(())
    }

    /// Absolute pointer-grab writeback; shares floating memory, rule limits and work-area
    /// clamping with keyboard moves instead of rereading a potentially queued HWND move.
    pub(crate) fn place_float_from_pointer(
        &mut self,
        window: WindowId,
        rect: Rect,
        backend: &BackendHandle,
    ) {
        self.place_float(window, rect, backend);
    }

    /// Move a floating window by `(dx, dy)` pixels (niri nudges by 50).
    pub fn float_move_by(
        &mut self,
        window_id: WindowId,
        dx: i32,
        dy: i32,
        backend: &BackendHandle,
    ) {
        let Some(rect) = self.float_rect_of(window_id) else {
            return;
        };
        self.place_float(
            window_id,
            Rect::new(rect.loc.x + dx, rect.loc.y + dy, rect.size.w, rect.size.h),
            backend,
        );
    }

    /// Resize a floating window by `(dw, dh)` pixels; the top-left corner stays.
    pub fn float_resize_by(
        &mut self,
        window_id: WindowId,
        dw: i32,
        dh: i32,
        backend: &BackendHandle,
    ) {
        let Some(rect) = self.float_action_rect(window_id, backend) else {
            return;
        };
        let w = (rect.size.w as i32 + dw).max(120) as u32;
        let h = (rect.size.h as i32 + dh).max(80) as u32;
        self.place_float_rect(
            window_id,
            Rect::new(rect.loc.x, rect.loc.y, w, h),
            true,
            backend,
        );
    }

    /// Resize a floating window by a percentage of its monitor's work area.
    pub fn float_resize_percent(
        &mut self,
        window_id: WindowId,
        width_percent: i32,
        height_percent: i32,
        backend: &BackendHandle,
    ) {
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        let Some(work) = self.monitors.get(&output).map(|m| m.work_area) else {
            return;
        };
        self.float_resize_by(
            window_id,
            work.size.w as i32 * width_percent / 100,
            work.size.h as i32 * height_percent / 100,
            backend,
        );
    }

    /// Give a floating window the width `fraction` of its monitor's work area.
    pub fn float_set_width_fraction(
        &mut self,
        window_id: WindowId,
        fraction: f64,
        backend: &BackendHandle,
    ) {
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        let Some(work) = self.monitors.get(&output).map(|m| m.work_area) else {
            return;
        };
        let Some(rect) = self.float_action_rect(window_id, backend) else {
            return;
        };
        let w = ((work.size.w as f64 * fraction).round() as u32).max(120);
        self.place_float_rect(
            window_id,
            Rect::new(rect.loc.x, rect.loc.y, w, rect.size.h),
            true,
            backend,
        );
    }

    /// Give a floating window the keyboard focus (switching to its workspace first
    /// when that is not the active one) and bring it to the top of the float stack.
    /// `false` when `window_id` is not a floating window.
    pub fn focus_float(&mut self, window_id: WindowId, backend: &BackendHandle) -> bool {
        if self.parked(window_id) {
            self.show_scratchpad(Some(window_id), backend);
            return true;
        }
        if !self.floating_windows.contains(&window_id) {
            return false;
        }
        if let Some((output, workspace)) = self.float_location(window_id) {
            self.monitors.set_focused(output);
            let needs_switch = self
                .monitors
                .get(&output)
                .map_or(false, |m| m.active_workspace != workspace);
            if needs_switch {
                self.switch_workspace(workspace, backend);
            }
            self.touch_float(window_id);
            self.record_ipc_foreground(window_id);
            self.activate_now(window_id, backend);
            // The tile that holds the engine focus is not the target of this activation: the
            // layout pass must not hand the foreground to it now.
            self.last_activated = self
                .monitors
                .get(&output)
                .and_then(|m| m.focus_window)
                .or(Some(window_id));
            self.raise_floats(output);
        }
        true
    }

    /// Switch a floating window between niri's width presets: a third, a half and
    /// two thirds of its monitor's work area (`forwards`: the next wider one, else the
    /// next narrower one).
    pub fn float_cycle_width(
        &mut self,
        window_id: WindowId,
        forwards: bool,
        backend: &BackendHandle,
    ) {
        let Some((output, workspace)) = self.float_location(window_id) else {
            return;
        };
        let Some(work) = self.monitors.get(&output).map(|m| m.work_area) else {
            return;
        };
        let Some(rect) = self.float_action_rect(window_id, backend) else {
            return;
        };
        let scale = self.monitors.get(&output).map_or(1.0, |m| m.scale_factor);
        let presets = self.column_presets_for_workspace(output, workspace);
        let widths: Vec<i32> = presets
            .iter()
            .map(|spec| match spec {
                crate::config::types::SizeSpec::Proportion(p) => {
                    (work.size.w as f64 * p).round() as i32
                }
                crate::config::types::SizeSpec::Fixed(px) => (*px as f64 * scale).round() as i32,
            })
            .collect();
        let remembered = self.float_homes.get(&window_id).and_then(|home| {
            if home.width_preset_list == presets {
                home.width_preset_idx
            } else {
                None
            }
        });
        let next = Self::next_preset_index(remembered, rect.size.w as i32, &widths, forwards);
        self.place_float_rect(
            window_id,
            Rect::new(
                rect.loc.x,
                rect.loc.y,
                widths[next].max(50) as u32,
                rect.size.h,
            ),
            true,
            backend,
        );
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            home.width_preset_idx = Some(next);
            home.width_preset_list = presets;
        }
    }

    /// Centre a floating window on its monitor's work area, keeping its size.
    pub fn float_center(&mut self, window_id: WindowId, backend: &BackendHandle) {
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        let Some(work) = self.monitors.get(&output).map(|m| m.work_area) else {
            return;
        };
        let Some(rect) = self.float_rect_of(window_id) else {
            return;
        };
        self.place_float(
            window_id,
            Rect::new(
                work.loc.x + (work.size.w as i32 - rect.size.w as i32) / 2,
                work.loc.y + (work.size.h as i32 - rect.size.h as i32) / 2,
                rect.size.w,
                rect.size.h,
            ),
            backend,
        );
    }

    /// Move a floating window to workspace id `workspace_id` of its monitor.  The
    /// window disappears with its old workspace and shows up with the new one.
    pub fn float_move_to_workspace(
        &mut self,
        window_id: WindowId,
        workspace_id: i32,
        backend: &BackendHandle,
    ) {
        if self.scratchpad.contains_key(&window_id) {
            return;
        }
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        let rect = self.float_rect_of(window_id);
        let seq = self.next_float_seq();
        if let Some(monitor) = self.monitors.get_mut(&output) {
            monitor
                .workspaces
                .entry(workspace_id)
                .or_insert_with(crate::layout::Workspace::new);
        }
        match self.float_homes.get_mut(&window_id) {
            Some(home) => {
                home.workspace = workspace_id;
                home.seq = seq;
            }
            None => {
                let rect = rect.unwrap_or_else(|| self.initial_float_rect(window_id, output));
                self.float_homes.insert(
                    window_id,
                    FloatHome {
                        output,
                        workspace: workspace_id,
                        rect,
                        position_history: super::floating_position::PositionHistory::new(
                            rect,
                            self.tiled_windows.get(&window_id).map(|info| info.bounds),
                        ),
                        order: seq,
                        seq,
                        width_preset_idx: None,
                        width_preset_list: Vec::new(),
                        height_preset_idx: None,
                        height_preset_list: Vec::new(),
                    },
                );
            }
        }
        self.refresh_float_presets();
        self.maintain_empty_workspace(output);
        self.apply_layout_for_monitor(output, backend);
    }

    /// Ask a window to close.  For a dialog or popup that has the focus the dialog is
    /// closed, not the application window that owns it (like Alt+F4).
    pub fn close_target(&mut self, target: ActionTarget) {
        let hwnd = if target.focus_hwnd != 0 {
            target.focus_hwnd
        } else {
            target.window.as_isize()
        };
        if hwnd == target.window.as_isize() {
            self.prepare_close_transition(target.window);
        }
        self.close_window(hwnd);
        // The window leaves the layout when its destroy event arrives.
    }

    /// Close the window the engine's own state points at.
    pub fn close_focused_window(&mut self, _backend: &BackendHandle) {
        if let Some(target) = self.state_target() {
            self.close_target(target);
        }
    }

    /// Toggle fullscreen for the window the engine's own state points at.
    pub fn toggle_fullscreen(&mut self, backend: &BackendHandle) {
        if let Some(target) = self.state_target() {
            self.toggle_fullscreen_for(target.window, backend);
        }
    }

    /// Apply the configured DWM drop-shadow state to a single window.
    ///
    /// When `shadow_enable` is `true` we extend the DWM frame into the client
    /// area by a single pixel along the top edge.  This is the canonical
    /// trick for re-enabling the OS drop-shadow on borderless / styled-down
    /// windows without affecting their visible layout — DWM only paints the
    /// shadow when at least one frame margin is non-zero, but a 1 px top
    /// margin is small enough to escape user notice.
    ///
    /// When `shadow_enable` is `false` we reset all four margins to 0, which
    /// suppresses the shadow.
    ///
    /// The result is recorded in `shadow_applied` so we only call into DWM
    /// once per window — Windows Terminal and some Electron apps render
    /// their content area black after a fresh `DwmExtendFrameIntoClientArea`
    /// call until they receive the next paint message, so repeating the call
    /// on every layout pass causes visible flicker.
    fn apply_shadow_for_window(&mut self, hwnd: isize) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
        use windows::Win32::UI::Controls::MARGINS;

        let window_id = WindowId::new(hwnd);
        if self.shadow_applied.contains(&window_id) {
            return;
        }

        let config = self
            .locate_window(window_id)
            .map(|(output, _, _)| output)
            .or_else(|| self.float_homes.get(&window_id).map(|home| home.output))
            .or_else(|| self.minimized.get(&window_id).map(|window| window.output))
            .map(|output| self.config_for_window(window_id, output))
            .unwrap_or(&self.config)
            .clone();
        let margins = if config.shadow_enable {
            // 1 px top extension — the smallest value that re-enables DWM's
            // drop shadow without producing a visible gap inside the window.
            MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 1,
                cyBottomHeight: 0,
            }
        } else {
            MARGINS {
                cxLeftWidth: 0,
                cxRightWidth: 0,
                cyTopHeight: 0,
                cyBottomHeight: 0,
            }
        };

        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(hwnd_win, &margins);
        }
        self.shadow_applied.insert(window_id);
    }

    /// niri-parity "blur backdrop": when a matching window rule sets
    /// `blur true`, request the Aero-style backdrop blur via
    /// `DwmEnableBlurBehindWindow`.  Idempotent per HWND — re-issuing the
    /// call on every layout pass is unnecessary work and matches the
    /// once-per-HWND pattern used by `apply_shadow_for_window`.  Pass
    /// `enabled = false` (typically on remove_window) to clear the flag and
    /// disable the blur.
    fn apply_window_blur(&mut self, hwnd: isize, enabled: bool) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{
            DwmEnableBlurBehindWindow, DWM_BB_ENABLE, DWM_BLURBEHIND,
        };

        let window_id = WindowId::new(hwnd);
        // Idempotent: once the requested state is in the set we skip; once
        // a window is dropped from the set, the next opt-in re-applies.
        let already_on = self.blur_applied.contains(&window_id);
        if enabled && already_on {
            return;
        }
        if !enabled && !already_on {
            return;
        }

        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        let bb = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE,
            fEnable: enabled.into(),
            hRgnBlur: windows::Win32::Graphics::Gdi::HRGN(std::ptr::null_mut()),
            fTransitionOnMaximized: false.into(),
        };
        let _ = unsafe { DwmEnableBlurBehindWindow(hwnd_win, &bb) };

        if enabled {
            self.blur_applied.insert(window_id);
        } else {
            self.blur_applied.remove(&window_id);
        }
    }

    /// Item 1 — Paint window title in the DWM-extended frame area.
    ///
    /// When `strip_frame` is on, the native caption bar is gone and the user
    /// cannot see the window title.  This function paints a thin GDI text
    /// strip at the top of the tile rect so the title remains visible after
    /// each layout pass.
    ///
    /// # Caveat
    /// The application will repaint over this strip on its own `WM_PAINT`.
    /// The title will therefore appear briefly after each layout pass and may
    /// be overdrawn by the app.  A sibling overlay window per tile is the
    /// correct long-term solution (niri uses composited overlays), but that
    /// requires a host HWND and a compositor hook.
    ///
    /// TODO(audit): app will overdraw; future fix is sibling overlay window per tile.
    fn paint_title_for_tile(&self, hwnd: isize, rect: Rect, title: &str, is_focused: bool) {
        let window_id = WindowId::new(hwnd);
        let config = self
            .locate_window(window_id)
            .map(|(output, _, _)| output)
            .or_else(|| self.float_homes.get(&window_id).map(|home| home.output))
            .or_else(|| self.minimized.get(&window_id).map(|window| window.output))
            .map(|output| self.config_for_window(window_id, output))
            .unwrap_or(&self.config);
        if !config.strip_frame {
            return;
        }
        use windows::Win32::Foundation::{COLORREF, HWND, RECT};
        use windows::Win32::Graphics::Gdi::{
            CreateSolidBrush, DeleteObject, DrawTextW, FillRect, GetDC, ReleaseDC, SetBkMode,
            SetTextColor, DT_LEFT, DT_SINGLELINE, DT_VCENTER, TRANSPARENT,
        };
        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        unsafe {
            let hdc = GetDC(hwnd_win);
            if hdc.is_invalid() {
                return;
            }
            // Background bar occupies the top 28 px of the tile.
            let bar_bg = if is_focused {
                COLORREF(0x00_60_3D_28) // warm dark focused bar
            } else {
                COLORREF(0x00_2D_2D_2D) // dark unfocused bar
            };
            let brush = CreateSolidBrush(bar_bg);
            let bar_rect = RECT {
                left: 0,
                top: 0,
                right: rect.size.w as i32,
                bottom: 28,
            };
            FillRect(hdc, &bar_rect, brush);
            let _ = DeleteObject(brush);

            // Title text — white, left-aligned, vertically centred in the bar.
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00_FF_FF_FF));
            let mut text_rect = RECT {
                left: 8,
                top: 0,
                right: rect.size.w as i32 - 8,
                bottom: 28,
            };
            let mut wide: Vec<u16> = title.encode_utf16().collect();
            let _ = DrawTextW(
                hdc,
                &mut wide,
                &mut text_rect,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER,
            );

            let _ = ReleaseDC(hwnd_win, hdc);
        }
    }

    /// Strip window frame decorations for tiling.
    /// Removes caption bar and thick frame so the window respects exact
    /// pixel positioning without invisible 7px borders.
    /// Saves the original style for later restoration.
    fn strip_frame_for_tiling(&mut self, hwnd: isize) {
        // Frame stripping is opt-in via config — many apps (Windows Terminal,
        // Edge, some Electron) render their content area black after style
        // changes until they receive a fresh paint. Default off for compatibility.
        let window_id = WindowId::new(hwnd);
        let config = self
            .locate_window(window_id)
            .map(|(output, _, _)| output)
            .or_else(|| self.float_homes.get(&window_id).map(|home| home.output))
            .or_else(|| self.minimized.get(&window_id).map(|window| window.output))
            .map(|output| self.config_for_window(window_id, output))
            .unwrap_or(&self.config)
            .clone();
        if !config.strip_frame {
            return;
        }

        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, GWL_STYLE, WS_CAPTION, WS_MAXIMIZEBOX,
            WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        };

        // Only strip if we haven't already saved styles for this window
        if self.saved_styles.contains_key(&window_id) {
            return;
        }

        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        unsafe {
            let style = GetWindowLongW(hwnd_win, GWL_STYLE) as u32;
            let ex_style = GetWindowLongW(hwnd_win, GWL_EXSTYLE) as u32;

            // Save original styles
            self.saved_styles.insert(window_id, style);
            self.saved_ex_styles.insert(window_id, ex_style);

            // Remove ALL frame decorations: caption, thick frame, sysmenu, min/max
            // WS_THICKFRAME is the key one — it adds invisible 7px resize borders
            // that cause overlap even after SetWindowPos positions the window exactly.
            let new_style = style
                & !(WS_CAPTION.0
                    | WS_THICKFRAME.0
                    | WS_SYSMENU.0
                    | WS_MINIMIZEBOX.0
                    | WS_MAXIMIZEBOX.0);
            SetWindowLongW(hwnd_win, GWL_STYLE, new_style as i32);

            // Remove WS_EX_WINDOWEDGE and WS_EX_CLIENTEDGE — these also add borders
            let new_ex_style = ex_style & !(0x0100 | 0x0200); // WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE
            SetWindowLongW(hwnd_win, GWL_EXSTYLE, new_ex_style as i32);

            // Extend DWM frame into client area.
            // Item 2: when shadow_enable is true, use 0-margins (instead of -1)
            // so DWM keeps painting the drop-shadow.  With -1 margins the DWM
            // shadow is stripped along with the invisible 7-px border.
            // When shadow_enable is false, use -1 to remove the invisible border.
            let margins = if config.shadow_enable {
                windows::Win32::UI::Controls::MARGINS {
                    cxLeftWidth: 0,
                    cxRightWidth: 0,
                    cyTopHeight: 0,
                    cyBottomHeight: 0,
                }
            } else {
                windows::Win32::UI::Controls::MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                }
            };
            let _ = windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea(hwnd_win, &margins);

            // Force frame recalculation
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd_win,
                windows::Win32::UI::WindowsAndMessaging::HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
            );
        }
        info!("Stripped frame for tiled window {}", hwnd);
        self.invalidate_native_bounds(window_id);
    }

    /// Make a window fullscreen by removing its frame and covering the monitor
    fn make_fullscreen(&mut self, hwnd: isize, rect: Rect, backend: &BackendHandle) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, GWL_STYLE, WS_CAPTION, WS_EX_APPWINDOW,
            WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        };

        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        // Mark the window as wiri's own before its style changes: the frame change echoes
        // on the hook thread at once, while the window can still be as big as its monitor,
        // and an unmarked echo reads as the application making itself fullscreen.
        backend.mark_self_applied(hwnd);

        unsafe {
            // Save current style
            let style = GetWindowLongW(hwnd_win, GWL_STYLE) as u32;
            let ex_style = GetWindowLongW(hwnd_win, GWL_EXSTYLE) as u32;

            let window_id = WindowId::new(hwnd);
            self.saved_styles.insert(window_id, style);
            self.saved_ex_styles.insert(window_id, ex_style);

            // Remove caption, thick frame, sysmenu, min/max boxes
            let new_style = style
                & !(WS_CAPTION.0
                    | WS_THICKFRAME.0
                    | WS_SYSMENU.0
                    | WS_MINIMIZEBOX.0
                    | WS_MAXIMIZEBOX.0);
            SetWindowLongW(hwnd_win, GWL_STYLE, new_style as i32);

            // Remove app window style
            let new_ex_style = ex_style & !WS_EX_APPWINDOW.0;
            SetWindowLongW(hwnd_win, GWL_EXSTYLE, new_ex_style as i32);
        }

        // Position window to cover entire monitor.  The frame is gone, so the frame IS
        // the visible window: place it exactly (the invisible border measured while it
        // still had a frame made it 7 px larger than the monitor), and measure it afresh
        // the next time it is placed with one.
        self.invalidate_native_bounds(WindowId::new(hwnd));
        let _ = backend.set_window_position_exact(
            hwnd,
            rect,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
        );
    }

    /// Restore a window's original style after exiting fullscreen
    fn restore_window_style(&mut self, hwnd: isize, backend: &BackendHandle) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_TOP, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        };

        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        let window_id = WindowId::new(hwnd);
        // Mark the window as wiri's own before its style changes: the frame change echoes
        // on the hook thread at once, while the window can still be as big as its monitor,
        // and an unmarked echo reads as the application making itself fullscreen.
        backend.mark_self_applied(hwnd);

        if let Some(&saved_style) = self.saved_styles.get(&window_id) {
            unsafe {
                SetWindowLongW(hwnd_win, GWL_STYLE, saved_style as i32);
            }
        }
        if let Some(&saved_ex_style) = self.saved_ex_styles.get(&window_id) {
            unsafe {
                SetWindowLongW(hwnd_win, GWL_EXSTYLE, saved_ex_style as i32);
            }
        }

        // Force frame recalculation
        unsafe {
            let _ = SetWindowPos(
                hwnd_win,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_FRAMECHANGED,
            );
        }
        // The frame is back: its invisible border has to be measured again.
        self.invalidate_native_bounds(window_id);
    }

    /// Get all monitors (mutable)
    pub fn monitors_mut(&mut self) -> &mut MonitorSet<OutputId, Monitor> {
        &mut self.monitors
    }

    /// Get all monitors
    pub fn monitors(&self) -> &MonitorSet<OutputId, Monitor> {
        &self.monitors
    }

    /// Get the focused output id.
    /// Delegates to `MonitorSet::focused_id()`.
    pub fn focused_output(&self) -> Option<OutputId> {
        self.monitors.focused_id()
    }

    /// Fullscreen is column-wide while the window belongs to a tabbed column.
    pub fn is_fullscreen(&self, window_id: WindowId) -> bool {
        self.effective_fullscreen(window_id)
    }

    /// Check if a window is floating
    pub fn is_floating(&self, window_id: WindowId) -> bool {
        self.floating_windows.contains(&window_id)
    }

    /// The user minimized this window; it is in no column until it is restored.
    pub fn is_minimized(&self, window_id: WindowId) -> bool {
        self.minimized.contains_key(&window_id)
    }

    /// The workspace id (not the user's number) a minimized window comes back to.
    pub fn minimized_workspace(&self, window_id: WindowId) -> Option<i32> {
        self.minimized.get(&window_id).map(|m| m.workspace)
    }

    /// The number (position from the top of its monitor) of the workspace a floating
    /// window belongs to.
    pub fn float_workspace_number(&self, window_id: WindowId) -> Option<i32> {
        if !self.floating_windows.contains(&window_id) {
            return None;
        }
        let (output, workspace) = self.float_location(window_id)?;
        Some(self.workspace_number_on(output, workspace))
    }

    /// The number of the workspace a minimized window comes back to.
    pub fn minimized_workspace_number(&self, window_id: WindowId) -> Option<i32> {
        let minimized = self.minimized.get(&window_id)?;
        Some(self.workspace_number_on(minimized.output, minimized.workspace))
    }

    /// The workspace id (not the user's number) a floating window belongs to.
    pub fn float_workspace(&self, window_id: WindowId) -> Option<i32> {
        if !self.floating_windows.contains(&window_id) {
            return None;
        }
        self.float_location(window_id)
            .map(|(_, workspace)| workspace)
    }

    /// Get all tiled windows (for IPC queries)
    pub fn tiled_windows(&self) -> &HashMap<WindowId, WindowInfo> {
        &self.tiled_windows
    }

    pub fn update_window_bounds(&mut self, window_id: WindowId, bounds: Rect) -> bool {
        let mut updated = false;
        if let Some(info) = self.tiled_windows.get_mut(&window_id) {
            info.bounds = bounds;
            updated = true;
        }
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            if home.rect.size.w != bounds.size.w {
                home.width_preset_idx = None;
            }
            if home.rect.size.h != bounds.size.h {
                home.height_preset_idx = None;
            }
            home.rect = bounds;
            home.position_history.authoritative(bounds, Some(bounds));
            self.float_memory.insert(window_id, bounds);
        }

        for monitor in self.monitors.values_mut() {
            for workspace in monitor.workspaces.values_mut() {
                for column in &mut workspace.columns {
                    for tile in &mut column.tiles {
                        if tile.window_id == window_id {
                            tile.cached_bounds = bounds;
                            updated = true;
                        }
                    }
                }
            }
        }

        self.sync_native_clip(window_id);
        updated
    }

    /// Effective sizing follows the selected tab without changing the column's state.
    pub fn window_sizing_mode(&self, window_id: WindowId) -> SizingMode {
        if self.effective_fullscreen(window_id) {
            SizingMode::Fullscreen
        } else if self.is_maximized_to_edges(window_id) {
            SizingMode::Maximized
        } else {
            self.window_sizing
                .get(&window_id)
                .copied()
                .unwrap_or(SizingMode::Normal)
        }
    }

    /// Set the focused output (e.g., when clicking on a monitor).
    /// Delegates to `MonitorSet::set_focused()`.
    pub fn set_focused_output(&mut self, output_id: OutputId) {
        // MonitorSet::set_focused already checks if the id is present.
        self.monitors.set_focused(output_id);
    }

    /// Update the layout configuration (e.g., on config reload)
    pub fn update_config(&mut self, config: LayoutConfig) {
        let tiled_heights = self.capture_tiled_height_presets();
        self.config = config;
        // Runtime ReserveArea changes reach cached output/workspace views too.
        self.refresh_layout_views_with_tiled_heights(tiled_heights);
    }

    /// A physical IPC reservation overlays the canonical global layer, including zero.
    pub fn set_runtime_reservation(&mut self, side: &str, pixels: i32) -> bool {
        let edge = match side {
            "top" => &mut self.runtime_reservations.top,
            "right" => &mut self.runtime_reservations.right,
            "bottom" => &mut self.runtime_reservations.bottom,
            "left" => &mut self.runtime_reservations.left,
            _ => return false,
        };
        *edge = Some(pixels);
        if self.full_config.is_some() {
            self.refresh_layout_views();
        } else {
            match side {
                "top" => self.config.reserve_top = pixels,
                "right" => self.config.reserve_right = pixels,
                "bottom" => self.config.reserve_bottom = pixels,
                "left" => self.config.reserve_left = pixels,
                _ => unreachable!(),
            }
            self.config.projected_struts = None;
        }
        true
    }

    /// Update animation settings from config
    pub fn update_animation_settings(
        &mut self,
        enabled: bool,
        duration_ms: u32,
        easing: crate::layout::Easing,
    ) {
        self.animation.set_enabled(enabled);
        self.animation.set_duration(duration_ms);
        self.animation.set_easing(easing);
        self.motion.enabled = enabled;
        self.motion.legacy_easing = true;
        self.motion.duration = duration_ms;
        self.motion.default_kind = Some(crate::layout::animation::AnimationKind::Easing {
            duration_ms,
            curve: easing,
        });
    }

    /// Check if animations are enabled and any are currently active (AnimationManager or
    /// per-window rect animations from `animating_rects`).
    pub fn has_active_animations(&self) -> bool {
        self.animation.has_active()
            || self
                .edge_states
                .values()
                .any(|s| matches!(s, EdgeState::Clipped { due: Some(_), .. }))
            || !self.animating_rects.is_empty()
            || self.transitions.active()
            || self.overview_camera.animating()
    }

    /// Convenience alias for `has_active_animations` — exposes whether any rect
    /// animations are currently in flight.
    pub fn animating(&self) -> bool {
        self.has_active_animations()
    }

    /// Check if animations are enabled
    pub fn animations_enabled(&self) -> bool {
        self.animation.is_enabled()
    }

    /// Tick all active animations by `delta_ms` milliseconds and issue SetWindowPos
    /// for any per-window rect animations that have progressed.
    ///
    /// Returns `true` if any animations are still running after this tick.
    /// Call this from the main event loop (~60 fps).  `backend` is required so
    /// the method can issue `set_window_position` calls directly.
    ///
    /// The no-backend variant `tick_animations(delta_ms)` (which calls this
    /// with a no-op backend) is retained for callers that do not yet pass a
    /// backend handle (e.g. the legacy call site in `main.rs`).
    pub fn tick_animations(&mut self, delta_ms: u32) -> bool {
        // Legacy no-backend variant — advances the AnimationManager (scroll/slide
        // animations) but does NOT issue SetWindowPos for rect animations.
        // Retained so existing call sites (e.g. main.rs) compile unchanged.
        // Callers that own a BackendHandle should prefer `tick_animations_with_backend`.
        if !self.animation.is_enabled() {
            return !self.animating_rects.is_empty();
        }
        let results = self.animation.tick(delta_ms);
        for (target, value) in results {
            match target {
                crate::layout::AnimationTarget::ScrollX(output_id) => {
                    if let Some(monitor) = self.monitors.get_mut(&output_id) {
                        if let Some(workspace) = monitor.workspace_mut() {
                            workspace.scroll_offset.x = value as i32;
                        }
                    }
                }
                crate::layout::AnimationTarget::WindowX(window_id) => {
                    if let Some(info) = self.tiled_windows.get_mut(&window_id) {
                        info.bounds.loc.x = value as i32;
                    }
                }
                crate::layout::AnimationTarget::WindowY(window_id) => {
                    if let Some(info) = self.tiled_windows.get_mut(&window_id) {
                        info.bounds.loc.y = value as i32;
                    }
                }
                crate::layout::AnimationTarget::WindowW(window_id) => {
                    if let Some(info) = self.tiled_windows.get_mut(&window_id) {
                        info.bounds.size.w = value as u32;
                    }
                }
                crate::layout::AnimationTarget::WindowH(window_id) => {
                    if let Some(info) = self.tiled_windows.get_mut(&window_id) {
                        info.bounds.size.h = value as u32;
                    }
                }
                crate::layout::AnimationTarget::Opacity(window_id) => {
                    if let Some(info) = self.tiled_windows.get(&window_id) {
                        let alpha = (value as f32 / 255.0).clamp(0.0, 1.0);
                        self.apply_window_opacity(info.hwnd, alpha);
                    }
                }
                crate::layout::AnimationTarget::WorkspaceX(output_id) => {
                    let _ = output_id;
                }
            }
        }
        self.animation.has_active() || !self.animating_rects.is_empty()
    }

    /// Record that a window should animate from its current rect to `target_rect`.
    /// Called externally before `apply_layout_for_monitor` to pre-seed the animation;
    /// also used internally by `apply_layout_for_monitor` when animations are enabled.
    pub fn animating_to_target(&mut self, wid: WindowId, target_rect: Rect) {
        if !self.animation.is_enabled() {
            return;
        }
        let start_rect = self
            .applied_state
            .get(&wid)
            .map(|s| s.rect)
            .unwrap_or(Rect::new(0, 0, 0, 0));
        if start_rect == target_rect {
            return;
        }
        self.queue_rect(wid, start_rect, target_rect);
    }

    /// Trigger scroll animation for a monitor's workspace.
    /// Call before changing scroll_offset directly.
    pub fn animate_scroll(&mut self, output_id: OutputId, target_offset: i32) {
        let current_offset = self
            .monitors
            .get(&output_id)
            .and_then(|m| m.workspace())
            .map(|w| w.scroll_offset.x)
            .unwrap_or(0);

        if current_offset == target_offset {
            return;
        }

        let target = crate::layout::AnimationTarget::ScrollX(output_id);
        self.animation
            .animate(target, current_offset as f64, target_offset as f64);
    }

    /// Trigger focus animation for a window.
    /// Call before changing focus_window.
    pub fn animate_focus_change(&mut self, window_id: WindowId, target_rect: crate::utils::Rect) {
        if !self.animation.is_enabled() {
            return;
        }
        // Read the current position from the workspace's calculated layout
        // (not the stale cached info.bounds which is only updated at registration time).
        let cfg = self
            .monitors
            .focused_id()
            .map(|output| self.active_workspace_config(output))
            .unwrap_or(&self.config);
        let default_w = cfg.column_width as i32;
        let gap = cfg.column_gap;
        let current_pos = self
            .monitors
            .focused_id()
            .and_then(|oid| self.monitors.get(&oid))
            .and_then(|m| m.workspace())
            .and_then(|ws| ws.current_position_for(window_id, default_w, gap));

        let (current_x, current_y) = match current_pos {
            Some(r) => (r.loc.x as f64, r.loc.y as f64),
            // Fall back to cached bounds if workspace lookup fails
            None => {
                if let Some(info) = self.tiled_windows.get(&window_id) {
                    (info.bounds.loc.x as f64, info.bounds.loc.y as f64)
                } else {
                    return;
                }
            }
        };

        let target_x = target_rect.loc.x as f64;
        let target_y = target_rect.loc.y as f64;

        if (current_x - target_x).abs() > 1.0 {
            self.animation.animate(
                crate::layout::AnimationTarget::WindowX(window_id),
                current_x,
                target_x,
            );
        }
        if (current_y - target_y).abs() > 1.0 {
            self.animation.animate(
                crate::layout::AnimationTarget::WindowY(window_id),
                current_y,
                target_y,
            );
        }
    }

    /// Toggle overview mode — zooms out to show all columns in a grid
    pub fn toggle_overview(&mut self, backend: &BackendHandle) {
        if self.overview_camera.closing && self.thumbnail_overview.is_some() {
            self.enter_overview(backend);
        } else if self.overview.is_some() {
            self.exit_overview(backend);
        } else {
            self.enter_overview(backend);
        }
    }

    /// Enter overview mode — niri's fixed-zoom camera over the workspace stack.
    ///
    /// niri never fits the workspaces to the screen: the overview is the same
    /// infinite grid seen through `overview { zoom }` (clamped to niri's
    /// 0.0001..=0.75 by `compute_overview_zoom`, src/layout/mod.rs:5034), with every
    /// workspace of the monitor stacked vertically - empty workspaces included -
    /// and the focused one centred (src/layout/monitor.rs:1467).  Each workspace
    /// keeps its own horizontal camera, so opening the overview does not reset the
    /// view offset.
    pub fn enter_overview(&mut self, backend: &BackendHandle) {
        if self.thumbnail_overview.is_some() {
            self.enter_workspace_overview(backend);
            return;
        }
        if self.is_overview() {
            return;
        }
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };
        let zoom = overview_geometry::configured_zoom(self.overview_options().zoom);
        let (view, ids) = match self.monitors.get(&focused_output) {
            Some(m) => (m.work_area, m.workspace_ids()),
            None => return,
        };
        let render_index = self.overview_camera_target(focused_output).unwrap_or(0.0);
        let rects = overview_geometry::workspace_rects(view, ids.len(), render_index, zoom);
        let workspace_offsets: Vec<(i32, i32)> = ids
            .iter()
            .copied()
            .zip(rects.iter().map(|rect| rect.loc.y - view.loc.y))
            .collect();

        info!(
            "Entering overview: zoom={:.3} ({} workspaces, view {}x{})",
            zoom,
            ids.len(),
            view.size.w,
            view.size.h
        );

        self.overview = Some(OverviewState {
            zoom,
            workspace_offsets,
        });
        crate::a11y::announce_overview(true);

        // niri-parity DWM-thumbnail overview.  When a sink is installed,
        // open a session and register a thumbnail for every visible
        // tile across every workspace on the focused monitor.  The
        // engine then routes per-tile rects into the sink during the
        // subsequent `apply_layout_for_monitor` pass instead of
        // physically resizing the source HWNDs.
        if let Some(sink) = self.thumbnail_overview.clone() {
            sink.enter();
            if let Some(monitor) = self.monitors.get(&focused_output) {
                for ws in monitor.workspaces.values() {
                    for col in ws.columns.iter() {
                        for tile in col.tiles.iter() {
                            sink.register(tile.window_id, tile.window_id.as_isize());
                        }
                    }
                }
            }
        }

        // Banner: show on the focused monitor.  No-op when the global
        // banner singleton hasn't been wired (unit tests, --headless paths).
        if let Some(m) = self.monitors.get(&focused_output) {
            crate::overlay::overview_banner::global_show(Some(crate::overlay::MonitorBounds {
                x: m.bounds.loc.x,
                y: m.bounds.loc.y,
                w: m.bounds.size.w as i32,
                h: m.bounds.size.h as i32,
            }));
        }

        self.apply_layout_for_monitor(focused_output, backend);
    }

    /// Exit overview mode — return to normal tiling.
    ///
    /// While overview is active we show every tile on every workspace; on
    /// exit we must hide those that don't belong to the currently active
    /// workspace so the user is back to a single workspace's view.  The
    /// `applied_state` cache for those tiles is also marked invisible so
    /// the next `apply_layout_for_monitor` pass re-issues `show_window(true)`
    /// when the user switches workspaces back.
    pub fn exit_overview(&mut self, backend: &BackendHandle) {
        if self.begin_overview_close() {
            return;
        }
        self.finish_overview_close(backend);
    }

    fn finish_overview_close(&mut self, backend: &BackendHandle) {
        let camera = std::mem::take(&mut self.overview_camera);
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };

        info!("Exiting overview mode");
        self.overview = None;
        crate::a11y::announce_overview(false);
        crate::overlay::overview_banner::global_hide();
        // niri-parity DWM-thumbnail overview: tear down the host window
        // and unregister every thumbnail.  No-op when no sink is wired.
        if let Some(sink) = self.thumbnail_overview.clone() {
            sink.exit();
        }
        // Moving around the overview can leave an empty workspace behind in the middle of
        // the stack (niri drops it once you have left it). Restore the one-trailing-empty
        // invariant on the way out, before deciding which tiles to hide.
        self.maintain_empty_workspace(focused_output);

        // All displays supplied live sources. Restore inactive tabs, rows and
        // floats on each without activating a window behind the user's choice.
        if camera.output.is_some() {
            let others: Vec<_> = self
                .monitors
                .keys()
                .copied()
                .filter(|o| *o != focused_output)
                .collect();
            for other in others {
                self.apply_layout_for_monitor_with_activation(other, backend, false);
            }
        }
        let to_hide: Vec<WindowId> = {
            let mut acc: Vec<WindowId> = Vec::new();
            if let Some(monitor) = self.monitors.get(&focused_output) {
                let active_ws = monitor.active_workspace;
                for (&ws_id, ws) in monitor.workspaces.iter() {
                    if ws_id == active_ws {
                        continue;
                    }
                    for col in &ws.columns {
                        for tile in &col.tiles {
                            acc.push(tile.window_id);
                        }
                    }
                }
            }
            acc
        };
        for wid in to_hide {
            if self.edge_auto(wid) {
                continue;
            }
            let _ = backend.show_window(wid.as_isize(), false);
            #[cfg(test)]
            {
                self.win32_call_count += 1;
            }
            self.note_hidden(wid);
        }

        // Re-scroll to the focused column
        if camera.dismissed {
            self.apply_layout_for_monitor_with_activation(focused_output, backend, false);
        } else if let Some(wid) = camera
            .selected_float
            .filter(|id| self.is_floating(*id) && !self.is_minimized(*id))
        {
            self.apply_layout_for_monitor_with_activation(focused_output, backend, false);
            self.focus_float(wid, backend);
        } else {
            self.scroll_to_focused_column(focused_output, backend);
        }
    }

    /// Check if overview mode is active
    pub fn is_overview(&self) -> bool {
        self.overview.is_some()
    }

    /// Get the current overview zoom level (1.0 = normal, <1.0 = zoomed out).
    /// Returns the inner zoom of `OverviewState` for backwards compat with
    /// callers that only care about the scale factor.
    pub fn overview_zoom(&self) -> f64 {
        self.overview.as_ref().map(|s| s.zoom).unwrap_or(1.0)
    }

    /// Item 4 — effective zoom for `calculate_positions`.
    ///
    /// Priority:
    /// 1. If a manual overview is active, use `overview_zoom()`.
    /// 2. Else if `auto_tile_zoom` is set, use that.
    /// 3. Otherwise 1.0 (no scaling).
    fn effective_zoom(&self) -> f64 {
        if self.overview.is_some() {
            return self.overview_zoom();
        }
        self.auto_tile_zoom.unwrap_or(1.0)
    }

    /// Borrow the full overview state. None when overview is not active.
    /// Currently used by the overview banner overlay to find the focused
    /// monitor's vertical extent.
    pub fn overview_state(&self) -> Option<&OverviewState> {
        self.overview.as_ref()
    }

    /// In overview mode, focus navigation wraps around and auto-scrolls to show the column
    pub fn overview_focus_left(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        let focused_output = self.monitors.focused_id()?;
        {
            if let Some(monitor) = self.monitors.get_mut(&focused_output) {
                let num_cols = monitor.workspace().map(|w| w.columns.len()).unwrap_or(0);
                if let Some(col) = monitor.focus_column {
                    // Wrap around
                    monitor.focus_column = if col == 0 {
                        Some(num_cols.saturating_sub(1))
                    } else {
                        Some(col - 1)
                    };
                    if let Some(workspace) = monitor.workspace() {
                        if let Some(new_col) = workspace.columns.get(monitor.focus_column.unwrap())
                        {
                            if let Some(tile) = new_col.tiles.first() {
                                monitor.focus_window = Some(tile.window_id);
                            }
                        }
                    }
                }
            }
        }
        self.apply_layout_for_monitor(focused_output, backend);
        self.monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
    }

    /// In overview mode, focus navigation wraps around
    pub fn overview_focus_right(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        let focused_output = self.monitors.focused_id()?;
        {
            if let Some(monitor) = self.monitors.get_mut(&focused_output) {
                let num_cols = monitor.workspace().map(|w| w.columns.len()).unwrap_or(0);
                if let Some(col) = monitor.focus_column {
                    // Wrap around
                    monitor.focus_column = if col >= num_cols.saturating_sub(1) {
                        Some(0)
                    } else {
                        Some(col + 1)
                    };
                    if let Some(workspace) = monitor.workspace() {
                        if let Some(new_col) = workspace.columns.get(monitor.focus_column.unwrap())
                        {
                            if let Some(tile) = new_col.tiles.first() {
                                monitor.focus_window = Some(tile.window_id);
                            }
                        }
                    }
                }
            }
        }
        self.apply_layout_for_monitor(focused_output, backend);
        self.monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
    }

    /// Select the focused window in overview mode and exit overview
    pub fn overview_select(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        let focused_output = self.monitors.focused_id()?;
        let focused_wid = self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window);
        self.exit_overview(backend);
        focused_wid
    }

    /// Get a reference to the current layout config
    pub fn config(&self) -> &LayoutConfig {
        &self.config
    }

    /// Get the window rules from configuration
    pub fn window_rules_ref(&self) -> &[crate::config::WindowRule] {
        &self.window_rules
    }

    /// Get the animation manager (mutable)
    pub fn animation_mut(&mut self) -> &mut crate::layout::AnimationManager {
        &mut self.animation
    }

    /// Get the animation manager
    pub fn animation(&self) -> &crate::layout::AnimationManager {
        &self.animation
    }

    /// Get the keybindings from configuration
    pub fn config_binds(&self) -> crate::config::BindsConfig {
        self.full_config
            .as_ref()
            .map(|c| c.binds.clone())
            .unwrap_or_default()
    }

    /// Borrow the full configuration if one has been set.
    pub fn full_config(&self) -> Option<&crate::config::Config> {
        self.full_config.as_ref()
    }

    /// Set the window rules from configuration.  The windows that are managed keep what the
    /// old rules decided until [`Self::reevaluate_all_window_rules`] looks at them again.
    pub fn set_window_rules(&mut self, rules: Vec<crate::config::WindowRule>) {
        self.rule_flags = rules::RuleFlags::of(&rules);
        self.window_rules = rules;
    }

    /// Set the full configuration (for keybind access and future use).
    ///
    /// Also rebuilds each connected output's projected `LayoutConfig` by
    /// folding its partial overrides onto `config.layout` before applying its
    /// scale. Subsequent layout passes consult `effective_config(oid)`.
    pub fn set_full_config(&mut self, config: crate::config::Config) {
        self.recent_reset();
        self.configure_motion(&config.animations);
        self.set_window_rules(config.window_rules.clone());

        self.full_config = Some(config);
        self.ensure_named_workspaces();
        // A reload rebuilds the layout views; it never re-places a realized workspace.
        self.refresh_layout_views();
    }

    /// Reconcile existing windows after the new config and output geometry
    /// have been published by the reload path.
    pub fn apply_reloaded_layout(&mut self, backend: &BackendHandle) {
        self.reevaluate_all_window_rules(backend);
        // New gaps, widths or output geometry can move a selected late column
        // beyond its old viewport. Reconcile each output's active selection
        // against the new layout before off-screen parking is calculated.
        let outputs: Vec<_> = self.monitors.keys().copied().collect();
        for output in outputs {
            self.reveal_focused_column(output);
        }
        // Reload invalidated the submitted geometry. Its authoritative final
        // layout must not be swallowed by a configure sent in the prior 16 ms;
        // there may be no later event to retry it (the same rule as gesture end).
        for monitor in self.monitors.values_mut() {
            for workspace in monitor.workspaces.values_mut() {
                for column in &mut workspace.columns {
                    for tile in &mut column.tiles {
                        tile.configure_throttle.last_send = None;
                    }
                }
            }
        }
        self.apply_all(backend);
    }

    /// Take a snapshot of the current monitor / workspace / column / tile
    /// structure suitable for serialisation to disk via
    /// [`crate::layout::snapshot::save_to`].
    pub fn snapshot(&self) -> crate::layout::snapshot::Snapshot {
        crate::layout::snapshot::Snapshot::from_monitors(&self.monitors)
    }

    /// Reapply a previously-loaded snapshot.  Tiles whose HWNDs are not
    /// present in `tiled_windows` are dropped silently so old snapshots
    /// continue to load cleanly.  Workspaces / columns are rebuilt from the
    /// snapshot; monitors that no longer exist on this machine are skipped.
    ///
    /// After load, callers should run `apply_all(backend)` to repaint the
    /// restored layout.
    pub fn apply_snapshot(&mut self, snap: &crate::layout::snapshot::Snapshot) {
        let surviving: HashSet<isize> = self
            .tiled_windows
            .keys()
            .copied()
            .filter(|w| {
                !self.minimized.contains_key(w)
                    && !self.held_sources.contains_key(w)
                    && !self.floating_windows.contains(w)
            })
            .map(|w| w.as_isize())
            .collect();
        for snap_mon in &snap.monitors {
            // Match by OutputId u64 — survives device-name → from_name re-hash.
            let mut found: Option<OutputId> = None;
            for oid in self.monitors.keys() {
                if oid.as_u64() == snap_mon.output_id {
                    found = Some(*oid);
                    break;
                }
            }
            let Some(oid) = found else { continue };
            let rebuilt = crate::layout::snapshot::rebuild_workspaces(snap_mon, &surviving);
            if let Some(monitor) = self.monitors.get_mut(&oid) {
                monitor.workspaces = rebuilt;
                monitor.active_workspace = snap_mon.active_workspace;
                // Keep the saved tab visible when restoring the first column's focus.
                let workspace = monitor.workspace();
                let focus = workspace.and_then(|ws| ws.columns.first()?.active_window());
                if let Some(ws) = workspace {
                    for tile in ws.columns.iter().flat_map(|col| &col.tiles) {
                        if let Some(state) = self.applied_state.get_mut(&tile.window_id) {
                            state.check_native_visibility(tile.window_id);
                        }
                    }
                }
                monitor.focus_column = focus.map(|_| 0);
                monitor.focus_window = focus;
            }
        }
        self.sync_min_widths();
    }

    // -----------------------------------------------------------------------
    // Item 1 — Layout presets: focused-workspace snapshot / restore
    // -----------------------------------------------------------------------

    /// Capture the active workspace on the focused monitor as a
    /// [`crate::layout::snapshot::LayoutSnapshot`].  Returns `None` when no
    /// monitor is focused or the monitor has no active workspace.
    ///
    /// The returned value can be serialised to JSON via serde and later fed
    /// to [`TilingEngine::restore_snapshot`] to recreate the layout.
    pub fn snapshot_current_workspace(&self) -> Option<crate::layout::snapshot::LayoutSnapshot> {
        use crate::layout::snapshot::{ColumnSnapshot, LayoutSnapshot, WorkspaceSnapshot};
        use crate::layout::workspace::ColumnDisplay;

        let oid = self.monitors.focused_id()?;
        let monitor = self.monitors.get(&oid)?;
        let ws_id = monitor.active_workspace;
        let ws = monitor.workspace()?;

        let columns: Vec<ColumnSnapshot> = ws
            .columns
            .iter()
            .map(|col| {
                let display_str = match col.display {
                    ColumnDisplay::Stacked => "stacked".to_string(),
                    ColumnDisplay::Tabbed { active_tab } => format!("tabbed:{}", active_tab),
                };
                ColumnSnapshot {
                    width: col.width,
                    display: display_str,
                    tiles: col.tiles.iter().map(|t| t.window_id.as_isize()).collect(),
                }
            })
            .collect();

        Some(LayoutSnapshot {
            workspaces: vec![WorkspaceSnapshot {
                id: ws_id,
                columns,
                scroll_offset_x: ws.scroll_offset.x,
            }],
            focused_workspace: Some(ws_id),
        })
    }

    /// Restore a [`crate::layout::snapshot::LayoutSnapshot`] onto the focused monitor.
    ///
    /// For each workspace in the snapshot:
    ///  * The workspace is created on the focused monitor if absent.
    ///  * Existing columns are cleared and rebuilt from the snapshot.
    ///  * Tiles whose HWND is no longer a valid window (`IsWindow` returns
    ///    false) are silently dropped — old snapshots remain usable.
    ///
    /// After restore, callers should invoke `apply_all(backend)` to repaint.
    pub fn restore_snapshot(
        &mut self,
        snap: &crate::layout::snapshot::LayoutSnapshot,
        backend: &crate::backend::BackendHandle,
    ) -> Result<(), String> {
        use crate::layout::workspace::{Column, ColumnDisplay, Tile, Workspace};
        use crate::utils::WindowId;
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::IsWindow;

        let oid = self
            .monitors
            .focused_id()
            .ok_or_else(|| "no focused monitor".to_string())?;

        for snap_ws in &snap.workspaces {
            // Ensure the workspace exists on the focused monitor.
            {
                let monitor = self
                    .monitors
                    .get_mut(&oid)
                    .ok_or_else(|| "focused monitor disappeared".to_string())?;
                monitor
                    .workspaces
                    .entry(snap_ws.id)
                    .or_insert_with(Workspace::new);
            }

            // Build new columns from the snapshot, dropping dead HWNDs.
            let mut new_columns: Vec<Column> = Vec::new();
            for snap_col in &snap_ws.columns {
                let mut col = Column::new();
                col.width = snap_col.width;
                // Parse display mode: "stacked" or "tabbed:<idx>".
                col.display = if snap_col.display.starts_with("tabbed:") {
                    let idx: usize = snap_col.display[7..].parse().unwrap_or(0);
                    ColumnDisplay::Tabbed { active_tab: idx }
                } else {
                    ColumnDisplay::Stacked
                };
                for &hwnd_raw in &snap_col.tiles {
                    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
                    let alive = unsafe { IsWindow(hwnd).as_bool() };
                    if !alive {
                        continue;
                    }
                    col.tiles.push(Tile::new(WindowId::new(hwnd_raw)));
                }
                if !col.tiles.is_empty() {
                    // Clamp tabbed active_tab to valid range.
                    if let ColumnDisplay::Tabbed { ref mut active_tab } = col.display {
                        *active_tab = (*active_tab).min(col.tiles.len() - 1);
                    }
                    new_columns.push(col);
                }
            }

            // Swap the workspace's columns for the rebuilt set.
            let monitor = self
                .monitors
                .get_mut(&oid)
                .ok_or_else(|| "focused monitor disappeared".to_string())?;
            if let Some(ws) = monitor.workspaces.get_mut(&snap_ws.id) {
                ws.columns = new_columns;
                ws.scroll_offset.x = snap_ws.scroll_offset_x;
            }
        }

        // Switch to the snapshot's focused workspace when specified.
        if let Some(fws) = snap.focused_workspace {
            let monitor = self
                .monitors
                .get_mut(&oid)
                .ok_or_else(|| "focused monitor disappeared".to_string())?;
            if monitor.workspaces.contains_key(&fws) {
                monitor.active_workspace = fws;
                let new_focus: Option<(usize, WindowId)> = monitor
                    .workspace()
                    .and_then(|ws| ws.columns.first())
                    .and_then(|col| col.tiles.first())
                    .map(|tile| (0usize, tile.window_id));
                match new_focus {
                    Some((c, w)) => {
                        monitor.focus_column = Some(c);
                        monitor.focus_window = Some(w);
                    }
                    None => {
                        monitor.focus_column = None;
                        monitor.focus_window = None;
                    }
                }
            }
        }

        self.sync_min_widths();
        self.apply_all(backend);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Item 3 — Mouse-wheel gap detection helper
    // -----------------------------------------------------------------------

    /// Returns `true` when the screen point `(x, y)` falls inside an
    /// inter-column gap on the focused monitor's active workspace.
    ///
    /// The gap zone between column `i` and column `i+1` spans from the right
    /// edge of column `i` to the left edge of column `i+1` (i.e. the full
    /// `column_gap` strip), with an additional `half_gap` of slop on either
    /// side to make the hit-zone easier to land on.
    ///
    /// `(x, y)` must be in screen (physical pixel) coordinates — the same
    /// coordinate system returned by `GetCursorPos`.
    ///
    /// Called from `src/input/low_level_hook.rs` to decide whether to consume
    /// a no-modifier `WM_MOUSEWHEEL` event as `Action::ScrollLeft/Right`.
    pub fn is_over_gap(&self, x: i32, y: i32) -> bool {
        let Some(oid) = self.monitors.focused_id() else {
            return false;
        };
        let Some(monitor) = self.monitors.get(&oid) else {
            return false;
        };

        // Confirm the point falls on this monitor's work area.
        let wa = monitor.work_area;
        if x < wa.loc.x
            || x >= wa.loc.x + wa.size.w as i32
            || y < wa.loc.y
            || y >= wa.loc.y + wa.size.h as i32
        {
            return false;
        }

        let Some(ws) = monitor.workspace() else {
            return false;
        };
        if ws.columns.len() < 2 {
            // A single column (or empty workspace) has no inter-column gap.
            return false;
        }

        let eff_cfg = self.active_workspace_config(oid);
        let gap = eff_cfg.column_gap;
        // Half-gap slop so the cursor doesn't have to land pixel-perfectly.
        let half_gap = (gap / 2).max(1);

        let work = Self::precise_tiling_area(monitor, eff_cfg);
        let work_x = work.loc.x;
        let (explicit, mins, maxs) = Self::column_inputs(ws);
        let (col_widths, _) =
            Self::column_widths_with_limits(&explicit, &mins, &maxs, work.width, gap, eff_cfg);

        // Walk the column layout and check if (x) lands in any gap zone.
        let scroll_x = ws.scroll_offset.x;
        let mut cursor = 0i32; // content-space x (before scroll and work_x offset)
        for (i, &cw) in col_widths.iter().enumerate() {
            if i + 1 < col_widths.len() {
                // The gap in screen-space starts right after this column.
                let gap_screen_start = work_x + cursor + cw - scroll_x;
                let gap_screen_end = gap_screen_start + gap;
                // Extend the zone by half_gap of slop on each side.
                if x >= gap_screen_start - half_gap && x < gap_screen_end + half_gap {
                    return true;
                }
            }
            cursor += cw + gap;
        }

        false
    }

    /// Return the layout configuration that applies to `output_id`. Canonical
    /// configs produce a projected view for every connected output, including
    /// those inheriting all global values. Without a cached view, the legacy
    /// global `self.config` is returned. Engine state-mutating methods that take an
    /// `OutputId` should prefer this accessor over reading `self.config`
    /// directly so per-monitor layout settings (column-width, gaps, etc.)
    /// are honoured on multi-monitor setups.
    pub fn effective_config(&self, output_id: OutputId) -> &LayoutConfig {
        self.config_per_monitor
            .get(&output_id)
            .unwrap_or(&self.config)
    }

    /// Apply opacity to a window using DWMWA_EXCLUDED_FROM_PEEK + layered window
    /// Set the DWM border color for a window (Windows 11+).
    /// Falls back silently on older Windows.
    ///
    /// Terminal-style apps (Windows Terminal / Cascadia, mintty, ConsoleWindow,
    /// Alacritty, WezTerm) extend their content into the non-client area via
    /// `ExtendsContentIntoTitleBar`, which paints over the DWMWA_BORDER_COLOR
    /// outline so the user sees no border on them.  For those classes we also
    /// set DWMWA_CAPTION_COLOR (attr 35) so the top edge is recoloured to
    /// match — gives the user *something* visible to indicate the tile is
    /// wiri-managed.  See `is_border_unfriendly_class`.
    fn set_dwm_border_color(&self, hwnd: isize, color_hex: &str) {
        use windows::Win32::Foundation::HWND;
        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);

        if let Some(color) = crate::config::types::parse_color(color_hex) {
            let [r, g, b, _a] = color;
            // DWMWA_BORDER_COLOR uses COLORREF: 0x00BBGGRR
            let colorref = (r as u32) | ((g as u32) << 8) | ((b as u32) << 16);
            let _ = unsafe {
                windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                    hwnd_win,
                    windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
                    &colorref as *const _ as *const _,
                    std::mem::size_of::<u32>() as u32,
                )
            };

            // Belt-and-braces for terminal-style apps that draw over the DWM
            // border: also colour the caption (DWMWA_CAPTION_COLOR, attr 35).
            // Caption-color is honoured even on windows with
            // ExtendsContentIntoTitleBar so the user gets a visible focus
            // indicator on Windows Terminal / mintty / Alacritty / WezTerm.
            //
            // Also flip DWMWA_USE_IMMERSIVE_DARK_MODE based on the requested
            // colour's brightness so any system-painted accent (e.g. the
            // 1-px chrome at window edges some apps still rely on) inherits a
            // contrasting tone instead of always defaulting to light.
            if self.is_border_unfriendly_window(hwnd) {
                const DWMWA_CAPTION_COLOR: i32 = 35;
                let caption_attr =
                    windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(DWMWA_CAPTION_COLOR);
                let _ = unsafe {
                    windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        hwnd_win,
                        caption_attr,
                        &colorref as *const _ as *const _,
                        std::mem::size_of::<u32>() as u32,
                    )
                };

                // brightness ≈ 0.299R + 0.587G + 0.114B (Rec. 601 luma)
                let luma = (299 * r as u32 + 587 * g as u32 + 114 * b as u32) / 1000;
                let use_dark: i32 = if luma < 128 { 1 } else { 0 };
                const DWMWA_USE_IMMERSIVE_DARK_MODE: i32 = 20;
                let dark_attr = windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                );
                let _ = unsafe {
                    windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                        hwnd_win,
                        dark_attr,
                        &use_dark as *const _ as *const _,
                        std::mem::size_of::<i32>() as u32,
                    )
                };
            }
        }
    }

    /// True for tile windows whose class is known to paint over the DWM-managed
    /// non-client area, hiding DWMWA_BORDER_COLOR.  Currently:
    ///
    /// * `CASCADIA_HOSTING_WINDOW_CLASS` — Windows Terminal / wt.exe
    /// * `mintty` — Cygwin / Git-for-Windows terminal
    /// * `ConsoleWindowClass` — classic conhost (rarely tiled directly)
    /// * `Alacritty` — Alacritty Windows port
    /// * `org.wezfurlong.wezterm` — WezTerm
    ///
    /// Class matching is case-insensitive and uses `starts_with` so future
    /// suffixes (e.g. CASCADIA_HOSTING_WINDOW_CLASS_v2) don't fall through.
    fn is_border_unfriendly_window(&self, hwnd: isize) -> bool {
        let window_id = WindowId::new(hwnd);
        let class = self
            .tiled_windows
            .get(&window_id)
            .map(|info| info.class_name.to_lowercase())
            .unwrap_or_default();
        if class.is_empty() {
            return false;
        }
        const NEEDLES: &[&str] = &[
            "cascadia_hosting_window_class",
            "mintty",
            "consolewindowclass",
            "alacritty",
            "org.wezfurlong.wezterm",
        ];
        NEEDLES.iter().any(|n| class.starts_with(n))
    }

    /// Push the "no colour" sentinel COLORREF to DWMWA_BORDER_COLOR so the
    /// system reverts to its default chrome (no wiri-painted outline).  Used
    /// by the `smart_borders` path when the active workspace has exactly one
    /// column with exactly one tile.  We use `0xFFFFFFFF` per the niri-parity
    /// brief — Windows treats this as `DWMWA_COLOR_DEFAULT`, which falls
    /// back to the OS-chosen border colour (effectively invisible on most
    /// theme/wallpaper combinations).  Separate function rather than an
    /// overload of `set_dwm_border_color` so the cache compare path can
    /// store an obviously distinct sentinel.
    fn set_dwm_border_color_none(&self, hwnd: isize) {
        use windows::Win32::Foundation::HWND;
        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        let colorref: u32 = 0xFFFF_FFFF;
        let _ = unsafe {
            windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd_win,
                windows::Win32::Graphics::Dwm::DWMWA_BORDER_COLOR,
                &colorref as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            )
        };
    }

    // =========================================================================
    // Item 1 — DWM acrylic/mica backdrop for tiles
    // =========================================================================

    /// Convert a backdrop name string to the `DWMSBT_*` enum value expected by
    /// `DwmSetWindowAttribute(DWMWA_SYSTEMBACKDROP_TYPE, …)`.
    ///
    /// | String       | Value | Meaning                |
    /// |--------------|-------|------------------------|
    /// | `"auto"`     | 0     | DWMSBT_AUTO (default)  |
    /// | `"none"`     | 1     | DWMSBT_NONE            |
    /// | `"mica"`     | 2     | DWMSBT_MAINWINDOW      |
    /// | `"acrylic"`  | 3     | DWMSBT_TRANSIENTWINDOW |
    /// | `"tabbed"`   | 4     | DWMSBT_TABBEDWINDOW    |
    ///
    /// Unknown strings fall back to 0 (`DWMSBT_AUTO`).
    pub fn backdrop_str_to_u32(name: &str) -> u32 {
        match name.to_lowercase().trim() {
            "auto" => 0,
            "none" => 1,
            "mica" => 2,
            "acrylic" => 3,
            "tabbed" => 4,
            _ => 0,
        }
    }

    /// Apply a `DWMWA_SYSTEMBACKDROP_TYPE` value to `hwnd`.
    ///
    /// `DWMWA_SYSTEMBACKDROP_TYPE` (attribute 38) is exported by windows-0.58
    /// and enables Mica/Acrylic/Tabbed Mica backdrops on Windows 11 22H2+.
    /// On older Windows the DWM call simply returns an error which we discard.
    fn apply_backdrop_for_window(&self, hwnd: isize, value: u32) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE};
        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        let _ = unsafe {
            DwmSetWindowAttribute(
                hwnd_win,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &value as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            )
        };
    }

    /// Cycle the global backdrop through auto → none → mica → acrylic → tabbed → auto
    /// and re-apply to every currently-tiled window.
    ///
    /// The cycle order matches the natural progression from "no backdrop" to
    /// "most opaque backdrop" so repeated presses give the user an interactive
    /// preview of each effect.
    pub fn toggle_backdrop_cycle(&mut self, backend: &BackendHandle) {
        let next = match self.config.backdrop.to_lowercase().trim() {
            "auto" => "none",
            "none" => "mica",
            "mica" => "acrylic",
            "acrylic" => "tabbed",
            _ => "auto",
        };
        info!("Cycling backdrop: {:?} → {:?}", self.config.backdrop, next);
        self.config.backdrop = next.to_string();
        self.refresh_layout_views();

        // Invalidate the backdrop cache for every tiled window so the next
        // layout pass re-applies the new value via `apply_backdrop_for_window`.
        let value = Self::backdrop_str_to_u32(&self.config.backdrop);
        for (&wid, _) in &self.tiled_windows {
            let hwnd = wid.as_isize();
            self.apply_backdrop_for_window(hwnd, value);
            // Update the cache so subsequent passes skip redundant calls.
            self.applied_state
                .entry(wid)
                .or_insert_with(AppliedState::unset)
                .backdrop = value;
        }
        let _ = backend; // kept for API symmetry; no layout recalc needed for backdrops
    }

    // =========================================================================
    // Item 3 — swap_columns + column_at_x helpers
    // =========================================================================

    /// Return the column index whose on-screen rect contains `x`, based on the
    /// last-computed `cached_bounds` of each column's first tile.
    ///
    /// Returns `None` when there are no columns or when `x` falls outside all
    /// column rects (e.g. over a gap or past the right edge).
    pub fn column_at_x(&self, x: i32) -> Option<usize> {
        let oid = self.monitors.focused_id()?;
        let monitor = self.monitors.get(&oid)?;
        let workspace = monitor.workspace()?;
        for (idx, col) in workspace.columns.iter().enumerate() {
            if let Some(b) = decor::column_drop_bounds(col) {
                if x >= b.loc.x && x < b.right() {
                    return Some(idx);
                }
            }
        }
        None
    }

    /// Swap two columns in the active workspace by their indices.
    ///
    /// After the swap, if `focus_column` pointed to `src_idx` it now points to
    /// `dst_idx` (focus follows the dragged column).  No-ops when either index
    /// is out of range or they are equal.  Calls `apply_layout_for_monitor`
    /// after mutating the column order so the screen reflects the new layout
    /// immediately.
    pub fn swap_columns(&mut self, src_idx: usize, dst_idx: usize, backend: &BackendHandle) {
        if src_idx == dst_idx {
            return;
        }
        let oid = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };
        {
            let monitor = match self.monitors.get_mut(&oid) {
                Some(m) => m,
                None => return,
            };
            let workspace = match monitor.workspace_mut() {
                Some(w) => w,
                None => return,
            };
            let len = workspace.columns.len();
            if src_idx >= len || dst_idx >= len {
                return;
            }
            workspace.columns.swap(src_idx, dst_idx);
            // Update focus_column so the user's focus follows the moved column.
            if monitor.focus_column == Some(src_idx) {
                monitor.focus_column = Some(dst_idx);
            } else if monitor.focus_column == Some(dst_idx) {
                monitor.focus_column = Some(src_idx);
            }
        }
        info!("swap_columns: {} ↔ {}", src_idx, dst_idx);
        self.apply_layout_for_monitor(oid, backend);
    }

    fn apply_window_opacity(&self, hwnd: isize, opacity: f32) {
        use windows::Win32::Foundation::HWND;
        let hwnd_win = HWND(hwnd as *mut std::ffi::c_void);
        // Use DWMWA_EXCLUDED_FROM_PEEK as a marker, and set per-frame opacity
        // via WS_EX_LAYERED + SetLayeredWindowAttributes if supported
        let alpha = (opacity * 255.0) as u8;
        unsafe {
            let ex_style = windows::Win32::UI::WindowsAndMessaging::GetWindowLongW(
                hwnd_win,
                windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
            );
            // Add WS_EX_LAYERED (0x80000)
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongW(
                hwnd_win,
                windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE,
                ex_style | 0x80000,
            );
            let _ = windows::Win32::UI::WindowsAndMessaging::SetLayeredWindowAttributes(
                hwnd_win,
                windows::Win32::Foundation::COLORREF(0),
                alpha,
                windows::Win32::UI::WindowsAndMessaging::LWA_ALPHA,
            );
        }
    }

    /// Close a window
    fn close_window(&self, hwnd: isize) {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
        unsafe {
            let _ = PostMessageW(
                HWND(hwnd as *mut std::ffi::c_void),
                windows::Win32::UI::WindowsAndMessaging::WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }

    // ---- Tabbed column engine methods ----
    // Wired from `Action::{ColumnToggleTabbed, TabNext, TabPrev}` in
    // `backend::message_loop::execute_action`.

    /// The latest visible-frame placement submitted by layout (including an
    /// animation's target). Observed WindowInfo bounds can still be stale while
    /// asynchronous Win32 positioning completes. Input uses this only to avoid
    /// warping to a parked or superseded rectangle; owned dialogs have no entry.
    pub(crate) fn pointer_warp_target(&self, window: WindowId) -> Option<Rect> {
        self.applied_state
            .get(&window)
            .map(|state| state.rect)
            .filter(|rect| rect.size.w > 0 && rect.size.h > 0)
    }

    /// Returns true if the applied_state cache is non-empty.
    /// The cache is always consulted inside `apply_layout_for_monitor`, so this
    /// method is primarily useful for determining whether the engine has ever
    /// applied any state (i.e., whether a full pass is warranted on first run).
    ///
    /// NOTE: Item 4 ("skip apply_all entirely") is intentionally NOT implemented
    /// as a separate dirty flag because with the Item 1 cache the per-tile
    /// comparison is O(1) and a full pass over 5-10 tiles is sub-microsecond.
    /// The cheapest correct thing is always to let apply_layout_for_monitor
    /// run and return immediately after the hash-lookup fast-path.
    pub fn applied_state_dirty(&self) -> bool {
        !self.applied_state.is_empty()
    }

    pub fn reapply_after_display_change(&mut self, backend: &BackendHandle) {
        // Windows can move a tile even when the final work area matches the
        // previous one. Invalidate positions so the layout writes them again.
        for state in self.applied_state.values_mut() {
            state.rect = AppliedState::unset().rect;
        }
        self.invalidate_all_native_bounds();
        self.apply_all(backend);
    }

    /// Re-apply layout to all monitors. Also syncs the urgent-window set from
    /// the WinEvent-driven registry in `backend::hooks` so window rules with
    /// `is-urgent` matchers see the freshest state on every pass.
    pub fn apply_all(&mut self, backend: &BackendHandle) {
        // Don't call refresh_urgent_states here — it wipes the set with the
        // hooks-global state and clobbers entries added programmatically (e.g.
        // via mark_urgent or in tests). main.rs forwards BackendEvent::WindowUrgent
        // directly to mark_urgent/clear_urgent, so urgent_windows stays in sync
        // without needing a wipe-and-replay every layout pass.
        for output_id in self.monitors.keys().copied().collect::<Vec<_>>() {
            self.apply_layout_for_monitor(output_id, backend);
        }
    }

    // -------------------------------------------------------------------------
    // Item 1 — move_window_to_workspace
    // -------------------------------------------------------------------------

    // -------------------------------------------------------------------------
    // Item 2 — move_window_to_monitor
    // -------------------------------------------------------------------------

    /// Move the focused window to the monitor in the given direction (Left/Right),
    /// ordered by the monitor's left edge (bounds.loc.x).
    pub fn move_window_to_monitor(&mut self, direction: ScrollDirection, backend: &BackendHandle) {
        let target = match direction {
            ScrollDirection::Left => monitor_actions::MonitorTarget::Left,
            ScrollDirection::Right => monitor_actions::MonitorTarget::Right,
        };
        self.move_window_to_monitor_action(None, &target, backend);
    }

    // -------------------------------------------------------------------------
    // Item 3 — center_focused_column
    // -------------------------------------------------------------------------

    /// Adjust scroll_offset so the focused column's center aligns with
    /// the work_rect's center.
    pub fn center_focused_column(&mut self, backend: &BackendHandle) {
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };

        self.refresh_strip_widths(focused_output);
        let cfg = self.active_workspace_config(focused_output).clone();
        let (focus_col, view_width, col_w) = {
            let monitor = match self.monitors.get(&focused_output) {
                Some(m) => m,
                None => return,
            };
            let fc = match monitor.focus_column {
                Some(c) => c,
                None => return,
            };
            let vw = Self::view_width_for_monitor(monitor, &cfg);
            let cw = monitor
                .workspace()
                .map(|w| Self::workspace_default_width(w, vw, &cfg))
                .unwrap_or_else(|| Self::effective_column_width(1, vw, &cfg));
            (fc, vw, cw)
        };

        if let Some(workspace) = self
            .monitors
            .get_mut(&focused_output)
            .and_then(|m| m.workspace_mut())
        {
            workspace.reveal_with_policy(
                focus_col,
                col_w,
                cfg.column_gap,
                view_width,
                CenterFocusedColumn::Always,
                false,
            );
        }

        self.apply_layout_for_monitor(focused_output, backend);
    }

    // -------------------------------------------------------------------------
    // niri's size grammar: set-column-width, set-window-height and the presets
    // -------------------------------------------------------------------------

    /// niri's default `preset-column-widths`: a third, a half and two thirds of the view.
    const PRESET_COLUMN_PROPORTIONS: [f64; 3] = [1.0 / 3.0, 0.5, 2.0 / 3.0];

    /// niri's default `preset-window-heights`: the same shares, of the column's height.
    const PRESET_WINDOW_PROPORTIONS: [f64; 3] = [1.0 / 3.0, 0.5, 2.0 / 3.0];

    /// The narrowest column a size change makes.
    const MIN_COLUMN_PX: i32 = 50;
    /// The widest one (niri has the same limit).
    const MAX_COLUMN_PX: i32 = 100_000;

    fn physical_size_change(change: SizeChange, scale: f64) -> SizeChange {
        match change {
            SizeChange::SetFixed(px) => SizeChange::SetFixed((px as f64 * scale).round() as i32),
            SizeChange::AdjustFixed(px) => {
                SizeChange::AdjustFixed((px as f64 * scale).round() as i32)
            }
            other => other,
        }
    }

    /// niri `set-column-width` / `set-window-width`: change the width of the focused
    /// column (`"50%"`, `"+10%"`, `"1200"`, `"+100"`).  A column with a width of its own
    /// is not maximized any more.
    pub fn set_column_width_by(&mut self, change: SizeChange, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let Some((workspace, column)) = self.monitors.get(&output).and_then(|monitor| {
            monitor
                .focus_column
                .map(|column| (monitor.active_workspace, column))
        }) else {
            return;
        };
        if self.change_tiled_column_width_at((output, workspace, column), None, change) {
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    /// Resize a named window or its tiled column without changing selection.
    pub fn set_window_width_for(
        &mut self,
        window: WindowId,
        change: SizeChange,
        backend: &BackendHandle,
    ) {
        if self.floating_windows.contains(&window) {
            self.float_apply_size_change(window, SizeAxis::Width, change, backend);
            return;
        }
        let Some(location) = self.locate_window(window) else {
            return;
        };
        if self.change_tiled_column_width_at(location, Some(window), change) {
            self.apply_layout_for_monitor(location.0, backend);
        }
    }

    fn change_tiled_column_width_at(
        &mut self,
        (output, workspace, col_idx): (OutputId, i32, usize),
        window: Option<WindowId>,
        change: SizeChange,
    ) -> bool {
        let Some((current, view, gap, extra, window)) =
            self.monitors.get(&output).and_then(|monitor| {
                let cfg = self.effective_config_for_workspace(output, workspace);
                let ws = monitor.workspaces.get(&workspace)?;
                let column = ws.columns.get(col_idx)?;
                let window = window.or_else(|| column.active_window());
                let view = Self::precise_tiling_area(monitor, cfg).width;
                Some((
                    column.resolved_width(Self::workspace_default_width(ws, view, cfg)),
                    view,
                    cfg.column_gap,
                    2 * window.map_or(cfg.border_inset(), |window| {
                        self.rule_border_inset(window, cfg)
                    }),
                    window,
                ))
            })
        else {
            return false;
        };
        let scale = self.monitors.get(&output).map_or(1.0, |m| m.scale_factor);
        let physical_change = Self::physical_size_change(change, scale);
        let width = physical_change.resolve(current, view, gap, extra);
        if let Some(column) = self
            .monitors
            .get_mut(&output)
            .and_then(|m| m.workspaces.get_mut(&workspace))
            .and_then(|w| w.columns.get_mut(col_idx))
        {
            // Keep the request, not a proportion reverse-engineered from a
            // minimum-clamped pixel cache. A small request can grow with the view.
            match change {
                SizeChange::SetProportion(milli) => {
                    column.set_proportion((milli as f64 / 100_000.0).max(0.0), view, gap);
                }
                SizeChange::AdjustProportion(milli) => {
                    let current = column
                        .width_proportion
                        .unwrap_or_else(|| (current + gap) as f64 / (view + gap as f64).max(1.0));
                    column.set_proportion((current + milli as f64 / 100_000.0).max(0.0), view, gap);
                }
                SizeChange::SetFixed(px) => {
                    column.set_fixed_logical(px.max(0) as f64, scale, extra)
                }
                SizeChange::AdjustFixed(_) => column.set_fixed_logical(
                    ((width as f64 - extra as f64) / scale).max(0.0),
                    scale,
                    extra,
                ),
            }
            if matches!(change, SizeChange::SetFixed(_) | SizeChange::AdjustFixed(_)) {
                column.width_fixed_window = window;
            }
        }
        true
    }

    /// The index of the preset a column takes next.  `remembered` is the preset the
    /// column was switched to last (and has not been resized since): the next one goes
    /// on from there.  Any other column gets the first preset wider than it is, going
    /// forwards, and the last one narrower than it, going back (niri's `toggle_width`).
    fn next_preset_index(
        remembered: Option<usize>,
        current_px: i32,
        resolved: &[i32],
        forwards: bool,
    ) -> usize {
        let len = resolved.len().max(1);
        match remembered {
            Some(idx) if forwards => (idx + 1) % len,
            Some(idx) => (idx + len - 1) % len,
            None if forwards => resolved
                .iter()
                .position(|&w| current_px + 1 < w)
                .unwrap_or(0),
            None => resolved
                .iter()
                .rposition(|&w| w + 1 < current_px)
                .unwrap_or(len - 1),
        }
    }

    /// niri `switch-preset-column-width` (`forwards`) and `-back`: the focused column
    /// takes the next preset width (a third, a half, two thirds of the view).
    pub fn switch_preset_column_width(&mut self, forwards: bool, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let Some((workspace, col_idx)) = self
            .monitors
            .get(&output)
            .and_then(|m| m.focus_column.map(|column| (m.active_workspace, column)))
        else {
            return;
        };
        if self.apply_column_width_preset(output, workspace, col_idx, forwards) {
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    /// The next preset width for column `col_idx` of `workspace` on `output`, applied to
    /// the column (no reveal, no layout). `false` when the column does not exist.
    pub(super) fn apply_column_width_preset(
        &mut self,
        output: OutputId,
        workspace: i32,
        col_idx: usize,
        forwards: bool,
    ) -> bool {
        let cfg = self
            .effective_config_for_workspace(output, workspace)
            .clone();
        let Some((current, view, gap)) = self.monitors.get(&output).and_then(|monitor| {
            let view = Self::precise_tiling_area(monitor, &cfg).width;
            let strip = monitor.workspaces.get(&workspace)?;
            let column = strip.columns.get(col_idx)?;
            let current = column.resolved_width(Self::workspace_default_width(strip, view, &cfg));
            Some((current, view, cfg.column_gap))
        }) else {
            return false;
        };
        let scale = self.monitors.get(&output).map_or(1.0, |m| m.scale_factor);
        let presets = self.column_presets_for_workspace(output, workspace);
        let resolved: Vec<i32> = presets
            .iter()
            .map(|spec| match spec {
                crate::config::types::SizeSpec::Proportion(p) => proportion_px(view, gap, *p),
                crate::config::types::SizeSpec::Fixed(px) => {
                    (*px as f64 * scale).round() as i32 + 2 * cfg.border_width.max(1)
                }
            })
            .collect();
        let Some((maximized, remembered)) = self
            .monitors
            .get(&output)
            .and_then(|m| m.workspaces.get(&workspace))
            .and_then(|w| w.columns.get(col_idx))
            .map(|c| (c.maximized, c.preset_idx))
        else {
            return false;
        };
        // A maximized column counts as a column as wide as the view.
        let idx = if maximized {
            Self::next_preset_index(None, view.floor() as i32, &resolved, forwards)
        } else {
            Self::next_preset_index(remembered, current, &resolved, forwards)
        };
        let width = resolved[idx].clamp(Self::MIN_COLUMN_PX, Self::MAX_COLUMN_PX) as u32;
        if let Some(column) = self
            .monitors
            .get_mut(&output)
            .and_then(|m| m.workspaces.get_mut(&workspace))
            .and_then(|w| w.columns.get_mut(col_idx))
        {
            match presets[idx] {
                crate::config::types::SizeSpec::Proportion(p) => {
                    column.set_proportion(p, view, gap)
                }
                crate::config::types::SizeSpec::Fixed(px) => {
                    column.set_fixed_logical(px as f64, scale, 2 * cfg.border_width.max(1))
                }
            }
            column.width = Some(width);
            column.preset_idx = Some(idx);
        }
        true
    }

    /// Set the focused column's width to a fraction of the view (the older wiri
    /// presets), or switch to the next preset width.
    pub fn set_column_width_preset(&mut self, preset: ColumnWidthPreset, backend: &BackendHandle) {
        let milli_percent = match preset {
            ColumnWidthPreset::Cycle => {
                self.switch_preset_column_width(true, backend);
                return;
            }
            ColumnWidthPreset::OneQuarter => 25_000,
            ColumnWidthPreset::OneThird => 33_333,
            ColumnWidthPreset::Half => 50_000,
            ColumnWidthPreset::TwoThirds => 66_667,
            ColumnWidthPreset::ThreeQuarters => 75_000,
            ColumnWidthPreset::Full => 100_000,
        };
        self.set_column_width_by(SizeChange::SetProportion(milli_percent), backend);
    }

    /// niri set-window-height: retain a concrete request for the target.
    /// The other auto windows share what remains; sole and tabbed columns can
    /// leave blank space below the requested height.
    pub fn set_window_height_by(&mut self, change: SizeChange, backend: &BackendHandle) {
        let Some(window) = self
            .monitors
            .focused()
            .and_then(|monitor| monitor.focus_window)
        else {
            return;
        };
        self.set_tiled_window_height_for(window, change, backend);
    }

    /// Resize an explicitly named window without selecting its output or workspace.
    pub fn set_window_height_for(
        &mut self,
        window: WindowId,
        change: SizeChange,
        backend: &BackendHandle,
    ) {
        if self.floating_windows.contains(&window) {
            self.float_apply_size_change(window, SizeAxis::Height, change, backend);
        } else {
            self.set_tiled_window_height_for(window, change, backend);
        }
    }

    fn set_tiled_window_height_for(
        &mut self,
        window: WindowId,
        change: SizeChange,
        backend: &BackendHandle,
    ) {
        let Some((output, workspace, col_idx)) = self.locate_window(window) else {
            return;
        };
        let Some(rendered) = self.tiled_column_rendered_heights(output, workspace, col_idx) else {
            return;
        };
        let Some(monitor) = self.monitors.get(&output) else {
            return;
        };
        let cfg = self.effective_config_for_workspace(output, workspace);
        let view_h = Self::precise_tiling_area(monitor, cfg).height;
        let gap = cfg.window_gap;
        let border = 2 * self.rule_border_inset(window, cfg);
        let Some(column) = monitor
            .workspaces
            .get(&workspace)
            .and_then(|workspace| workspace.columns.get(col_idx))
        else {
            return;
        };
        let Some(idx) = column.index_of(window) else {
            return;
        };
        let tile = &column.tiles[idx];
        let indicator = self.vertical_tab_indicator_space(column, cfg, 1.0);
        let tabbed = matches!(column.display, crate::layout::ColumnDisplay::Tabbed { .. });
        // Auto/Preset changes start from the rendered tile; Fixed changes
        // retain the stored request even when the current view clamps it.
        let current_px = if tile.height_preset_idx.is_none() && tile.height_proportion.is_none() {
            tile.preferred_height
                .map(|height| height as i32)
                .unwrap_or(rendered[idx])
        } else {
            rendered[idx]
        };
        let taken = if tabbed {
            0.0
        } else {
            column
                .tiles
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != idx)
                .map(|(_, tile)| tile.min_height.max(1) as f64 + gap as f64)
                .sum()
        };
        let capacity = (view_h - indicator as f64 - taken).max(1.0).floor() as i32;
        let physical_change = Self::physical_size_change(change, monitor.scale_factor);
        let proportional = matches!(
            &physical_change,
            SizeChange::SetProportion(_) | SizeChange::AdjustProportion(_)
        );
        let mut target_px = physical_change.resolve(current_px, view_h, gap, border);
        if proportional {
            target_px = target_px.saturating_sub(indicator);
        }
        // Working-area capacity is applied before the window's constraints;
        // a minimum still wins when it cannot fit the view or the maximum.
        target_px = target_px.min(capacity);
        if tile.max_height > 0 {
            target_px = target_px.min(tile.max_height as i32);
        }
        target_px = target_px
            .max(tile.min_height as i32)
            .max(border.saturating_add(1));
        if !self.prepare_tiled_height_owner(output, workspace, col_idx, window, &rendered) {
            return;
        }
        let Some(column) = self
            .monitors
            .get_mut(&output)
            .and_then(|monitor| monitor.workspaces.get_mut(&workspace))
            .and_then(|workspace| workspace.columns.get_mut(col_idx))
        else {
            return;
        };
        if !tabbed && column.tiles.len() > 1 {
            // Preserve the legacy weight API as compatibility bookkeeping.
            // Geometry uses the concrete request; other auto weights retain
            // their apparent ratios from the conversion above.
            let available =
                (view_h - (gap * (column.tiles.len() as i32 - 1)) as f64).max(1.0) as f32;
            let weights: Vec<f32> = column
                .tiles
                .iter()
                .map(|tile| tile.height_weight.max(0.1))
                .collect();
            let others = weights.iter().sum::<f32>() - weights[idx];
            let share = (target_px as f32 / available).clamp(0.05, 0.95);
            column.tiles[idx].height_weight = (share / (1.0 - share) * others).clamp(0.1, 10.0);
        }
        let tile = &mut column.tiles[idx];
        tile.preferred_height = Some(target_px as u32);
        tile.height_proportion = None;
        tile.height_preset_idx = None;
        self.rule_heights.remove(&window);
        self.apply_layout_for_monitor_with_activation(output, backend, false);
    }

    /// niri reset-window-height: tabbed columns reset all owners; a stacked
    /// column resets only the requested tile to its default auto weight.
    pub fn reset_window_height(&mut self, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let Some(monitor) = self.monitors.get_mut(&output) else {
            return;
        };
        let (Some(col_idx), Some(window)) = (monitor.focus_column, monitor.focus_window) else {
            return;
        };
        let Some(column) = monitor
            .workspace_mut()
            .and_then(|workspace| workspace.columns.get_mut(col_idx))
        else {
            return;
        };
        let tabbed = matches!(column.display, crate::layout::ColumnDisplay::Tabbed { .. });
        let mut reset = Vec::new();
        for tile in &mut column.tiles {
            if tabbed || tile.window_id == window {
                tile.height_weight = 1.0;
                tile.preferred_height = None;
                tile.height_proportion = None;
                tile.height_preset_idx = None;
                reset.push(tile.window_id);
            }
        }
        if reset.is_empty() {
            return;
        }
        for window in reset {
            self.rule_heights.remove(&window);
        }
        self.apply_layout_for_monitor_with_activation(output, backend, false);
    }

    /// Change the width or the height of a floating window (`set-column-width` /
    /// `set-window-height` on a float): proportions are of its monitor's work area.
    pub fn float_apply_size_change(
        &mut self,
        window_id: WindowId,
        axis: SizeAxis,
        change: SizeChange,
        backend: &BackendHandle,
    ) {
        let Some((output, _)) = self.float_location(window_id) else {
            return;
        };
        let Some((work, scale)) = self
            .monitors
            .get(&output)
            .map(|m| (m.work_area, m.scale_factor))
        else {
            return;
        };
        let Some(rect) = self.float_action_rect(window_id, backend) else {
            return;
        };
        let (current, view, least) = match axis {
            SizeAxis::Width => (rect.size.w as i32, work.size.w as i32, 120),
            SizeAxis::Height => (rect.size.h as i32, work.size.h as i32, 80),
        };
        let size = Self::physical_size_change(change, scale)
            .resolve(current, view, 0, 0)
            .clamp(least, view.max(least)) as u32;
        let resized = match axis {
            SizeAxis::Width => Rect::new(rect.loc.x, rect.loc.y, size, rect.size.h),
            SizeAxis::Height => Rect::new(rect.loc.x, rect.loc.y, rect.size.w, size),
        };
        self.place_float_rect(window_id, resized, true, backend);
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            match axis {
                SizeAxis::Width => home.width_preset_idx = None,
                SizeAxis::Height => home.height_preset_idx = None,
            }
        }
    }

    /// niri `move-window-to-floating` / `move-window-to-tiling`: float or tile a window
    /// (unlike `toggle-window-floating` nothing happens when it already is).
    pub fn set_window_floating(
        &mut self,
        window_id: WindowId,
        floating: bool,
        backend: &BackendHandle,
    ) {
        if !self.tiled_windows.contains_key(&window_id) {
            return;
        }
        match (floating, self.floating_windows.contains(&window_id)) {
            (true, false) => self.float_window(window_id, backend),
            (false, true) => self.unfloat_window(window_id, backend),
            _ => {}
        }
    }

    /// niri `focus-monitor-left` / `focus-monitor-right`: focus the monitor next to the
    /// focused one (the monitors are ordered from left to right; nothing happens at the
    /// edge) and give its focused window the keyboard.  `true` when the focus moved.
    pub fn focus_monitor_toward(
        &mut self,
        direction: ScrollDirection,
        backend: &BackendHandle,
    ) -> bool {
        let before = self.monitors.focused_id();
        let target = match direction {
            ScrollDirection::Left => monitor_actions::MonitorTarget::Left,
            ScrollDirection::Right => monitor_actions::MonitorTarget::Right,
        };
        self.focus_monitor_action(&target, backend);
        before != self.monitors.focused_id()
    }

    // -------------------------------------------------------------------------
    // Item 5 — resize_focused_column_by
    // -------------------------------------------------------------------------

    /// Grow or shrink the focused column by `delta_px` pixels.
    /// The minimum enforced width is 50 px.
    pub fn resize_focused_column_by(&mut self, delta_px: i32, backend: &BackendHandle) {
        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };

        let (_view_width, default_col_w) = {
            let monitor = match self.monitors.get(&focused_output) {
                Some(m) => m,
                None => return,
            };
            let cfg = self.active_workspace_config(focused_output);
            let vw = Self::view_width_for_monitor(monitor, cfg);
            let dw = monitor
                .workspace()
                .map(|w| Self::workspace_default_width(w, vw, cfg))
                .unwrap_or_else(|| Self::effective_column_width(1, vw, cfg));
            (vw, dw)
        };

        if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            if let Some(focus_col) = monitor.focus_column {
                if let Some(workspace) = monitor.workspace_mut() {
                    if let Some(column) = workspace.columns.get_mut(focus_col) {
                        let current = column.resolved_width(default_col_w);
                        let new_w = (current + delta_px).max(50) as u32;
                        column.set_width(Some(new_w));
                    }
                }
            }
        }

        self.apply_layout_for_monitor(focused_output, backend);
    }

    // -------------------------------------------------------------------------
    // niri-parity Round 4: column / tile rearrangement
    // -------------------------------------------------------------------------

    /// The focused monitor and the tile the column operations act on (the engine
    /// focus, which the action dispatcher has just synced with the OS foreground).
    fn column_op_target(&self) -> Option<(OutputId, WindowId)> {
        let output = self.monitors.focused_id()?;
        let window = self.monitors.get(&output)?.focus_window?;
        Some((output, window))
    }

    /// After a column operation: the focus window stays where it is wherever its
    /// column went, so re-anchor the focus column, keep it in view and lay out.
    fn finish_column_op(&mut self, output: OutputId, backend: &BackendHandle) {
        if let Some(monitor) = self.monitors.get_mut(&output) {
            let col = monitor
                .focus_window
                .and_then(|wid| monitor.workspace().and_then(|w| w.find_window_column(wid)));
            if col.is_some() {
                monitor.focus_column = col;
            }
        }
        self.reveal_focused_column(output);
        self.apply_layout_for_monitor(output, backend);
    }

    /// niri `consume-or-expel-window-left`: a window that is alone in its column
    /// joins the column on its left (at the bottom); one that shares its column
    /// leaves it as a column of its own on the left.  The window keeps the focus.
    pub fn consume_or_expel_window_left(&mut self, backend: &BackendHandle) {
        self.consume_or_expel_window(false, backend);
    }

    /// niri `consume-or-expel-window-right`.
    pub fn consume_or_expel_window_right(&mut self, backend: &BackendHandle) {
        self.consume_or_expel_window(true, backend);
    }

    pub fn edit_stack(&mut self, join_right: Option<bool>, backend: &BackendHandle) {
        let Some((output, window)) = self.column_op_target() else {
            return;
        };
        let changed = self
            .monitors
            .get_mut(&output)
            .is_some_and(|m| m.edit_stack(window, join_right));
        if changed {
            self.finish_column_op(output, backend);
        }
    }

    fn consume_or_expel_window(&mut self, right: bool, backend: &BackendHandle) {
        let Some((output, window)) = self.column_op_target() else {
            return;
        };
        let from_multi = self
            .locate_window(window)
            .and_then(|(o, w, c)| self.monitors.get(&o)?.workspaces.get(&w)?.columns.get(c))
            .is_some_and(|c| c.tiles.len() > 1);
        let moved = {
            let Some(workspace) = self
                .monitors
                .get_mut(&output)
                .and_then(|m| m.workspace_mut())
            else {
                return;
            };
            if right {
                workspace.consume_or_expel_right(window)
            } else {
                workspace.consume_or_expel_left(window)
            }
        };
        if moved.is_some() {
            if from_multi {
                self.apply_new_column_policy(window);
            }
            self.finish_column_op(output, backend);
        }
    }

    /// niri `consume-window-into-column`: the first window of the column on the
    /// right of the focused one moves to the bottom of the focused column.  The
    /// focus stays on the window that had it.  Nothing happens in the last column.
    pub fn consume_window_into_column(&mut self, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let moved = {
            let Some(monitor) = self.monitors.get_mut(&output) else {
                return;
            };
            let Some(col) = monitor.focus_column else {
                return;
            };
            let Some(workspace) = monitor.workspace_mut() else {
                return;
            };
            workspace.consume_into_column(col)
        };
        if moved.is_some() {
            self.finish_column_op(output, backend);
        }
    }

    /// niri `expel-window-from-column`: the BOTTOM window of the focused column
    /// becomes a column of its own on its right.  The focus stays in the column it
    /// was in (on the window above when the bottom window had it).  Nothing happens
    /// in a column with a single window.
    pub fn expel_window_from_column(&mut self, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let expelled = {
            let Some(monitor) = self.monitors.get_mut(&output) else {
                return;
            };
            let Some(col) = monitor.focus_column else {
                return;
            };
            let Some(workspace) = monitor.workspace_mut() else {
                return;
            };
            let Some(expelled) = workspace.expel_from_column(col) else {
                return;
            };
            if monitor.focus_window == Some(expelled) {
                let above = monitor
                    .workspace()
                    .and_then(|w| w.columns.get(col))
                    .and_then(|c| c.tiles.last())
                    .map(|t| t.window_id);
                if let Some(wid) = above {
                    monitor.focus_window = Some(wid);
                    monitor.focus_ring.push(wid);
                }
            }
            expelled
        };
        self.apply_new_column_policy(expelled);
        self.finish_column_op(output, backend);
    }

    /// niri `move-window-up` / `move-window-down`: the focused window changes
    /// places with its neighbour in the column and keeps the focus.
    pub fn move_window_in_column(&mut self, delta: i32, backend: &BackendHandle) {
        let Some((output, window)) = self.column_op_target() else {
            return;
        };
        let moved = self
            .monitors
            .get_mut(&output)
            .and_then(|m| m.workspace_mut())
            .map_or(false, |w| w.move_tile_within_column(window, delta));
        if moved {
            self.finish_column_op(output, backend);
        }
    }

    /// niri `focus-column-first`.
    pub fn focus_column_first(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::FirstColumn, backend)
    }

    /// niri `focus-column-last`.
    pub fn focus_column_last(&mut self, backend: &BackendHandle) -> Option<WindowId> {
        self.focus_step(focus_actions::FocusStep::LastColumn, backend)
    }

    /// niri `move-column-to-first` / `move-column-to-last`: the focused column
    /// (all its windows) goes to the start / end of the strip and keeps the focus.
    pub fn move_column_to_edge(&mut self, last: bool, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let moved = {
            let Some(monitor) = self.monitors.get_mut(&output) else {
                return;
            };
            let Some(col) = monitor.focus_column else {
                return;
            };
            let Some(workspace) = monitor.workspace_mut() else {
                return;
            };
            let target = if last {
                workspace.columns.len().saturating_sub(1)
            } else {
                0
            };
            workspace.move_column_to(col, target)
        };
        if let Some(new_col) = moved {
            if let Some(monitor) = self.monitors.get_mut(&output) {
                monitor.focus_column = Some(new_col);
            }
            self.reveal_focused_column(output);
            self.apply_layout_for_monitor(output, backend);
        }
    }

    /// niri `expand-column-to-available-width`: the focused column takes the room that the
    /// other columns on screen leave, without resizing them.  Only columns that are fully
    /// in view count (a column scrolled half out of it does not take room away), and the
    /// focused column has to be fully in view itself.  When it is the only column on
    /// screen it becomes maximized, so that `maximize-column` brings its width back.  A
    /// column that is maximized already is left alone.
    pub fn expand_column_to_available(&mut self, backend: &BackendHandle) {
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        // (focused column, its width, the room left, others on screen, where the leftmost
        // column that is fully in view starts, width of the view)
        let (active, active_width, available, others, leftmost_x, view) = {
            let Some(monitor) = self.monitors.get(&output) else {
                return;
            };
            let cfg = self.active_workspace_config(output);
            let (Some(active), Some(workspace)) = (monitor.focus_column, monitor.workspace())
            else {
                return;
            };
            if workspace.columns.get(active).map_or(true, |c| c.maximized) {
                return;
            }
            let view = Self::view_width_for_monitor(monitor, cfg);
            let gap = cfg.column_gap;
            let (explicit, mins, maxs) = Self::column_inputs(workspace);
            let (widths, _) =
                Self::column_widths_with_limits(&explicit, &mins, &maxs, view, gap, cfg);
            let scroll = workspace.scroll_offset.x;
            let mut x = 0;
            let mut taken = 0;
            let mut leftmost = None;
            let mut active_seen = false;
            let mut others = false;
            for (idx, w) in widths.iter().enumerate() {
                let col_x = x;
                x += w + gap;
                if col_x < scroll {
                    continue; // scrolled out on the left
                }
                if col_x + w > scroll + view {
                    break; // runs out of the view on the right
                }
                leftmost.get_or_insert(col_x);
                if idx == active {
                    active_seen = true;
                } else {
                    others = true;
                }
                taken += w + gap;
            }
            if !active_seen {
                return;
            }
            // What is left of the view once the columns in it and the gaps after them are
            // counted (the gap after the last column is not part of the view).
            let available = view + gap - taken;
            if available <= 0 {
                return;
            }
            (
                active,
                widths[active],
                available,
                others,
                leftmost.unwrap_or(0),
                view.max(Self::MIN_COLUMN_PX) as u32,
            )
        };

        if let Some(workspace) = self
            .monitors
            .get_mut(&output)
            .and_then(|m| m.workspace_mut())
        {
            if let Some(column) = workspace.columns.get_mut(active) {
                if others {
                    column.set_width(Some(
                        (active_width + available).max(Self::MIN_COLUMN_PX) as u32
                    ));
                    // Keep the columns that were in view in view: the leftmost stays at the
                    // left edge, the focused column grows to the right.
                    workspace.scroll_offset.x = leftmost_x.max(0);
                } else {
                    column.toggle_maximized(view);
                }
            }
        }
        self.reveal_focused_column(output);
        self.apply_layout_for_monitor(output, backend);
    }

    /// niri `maximize-column`: the focused column becomes as wide as the view
    /// (whatever its width and however many windows it has, one included); toggling
    /// it again gives the column the width it had.  Distinct from window-fullscreen,
    /// which covers the whole monitor.
    pub fn toggle_maximize_focused_column(&mut self, backend: &BackendHandle) {
        let Some(focused_output) = self.monitors.focused_id() else {
            return;
        };
        let view_width = match self.monitors.get(&focused_output) {
            Some(monitor) => {
                Self::view_width_for_monitor(monitor, self.active_workspace_config(focused_output))
                    .max(50) as u32
            }
            None => return,
        };
        if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            if let Some(focus_col_idx) = monitor.focus_column {
                if let Some(workspace) = monitor.workspace_mut() {
                    if let Some(column) = workspace.columns.get_mut(focus_col_idx) {
                        column.toggle_maximized(view_width);
                    }
                }
            }
        }
        self.reveal_focused_column(focused_output);
        self.apply_layout_for_monitor(focused_output, backend);
    }

    /// A maximized column is as wide as the view, and the view can change (another
    /// monitor, other gaps or reserved edges): follow it.
    fn refresh_maximized_widths(&mut self, output_id: OutputId) {
        let Some(view_width) = self.monitors.get(&output_id).map(|m| {
            Self::view_width_for_monitor(m, self.active_workspace_config(output_id)).max(50) as u32
        }) else {
            return;
        };
        if let Some(monitor) = self.monitors.get_mut(&output_id) {
            for workspace in monitor.workspaces.values_mut() {
                for column in workspace.columns.iter_mut().filter(|c| c.maximized) {
                    if column.width != Some(view_width) {
                        column.width = Some(view_width);
                    }
                }
            }
        }
    }

    /// Resize the focused column by a percentage of the work-area width.
    /// `delta_percent` is in the range -100..=100; positive grows, negative
    /// shrinks. An empty work area leaves the current width intact.
    pub fn resize_focused_column_by_percent(
        &mut self,
        delta_percent: i32,
        backend: &BackendHandle,
    ) {
        let Some(focused_output) = self.monitors.focused_id() else {
            return;
        };

        let (view_width, default_col_w) = {
            let Some(monitor) = self.monitors.get(&focused_output) else {
                return;
            };
            let cfg = self.active_workspace_config(focused_output);
            let vw = Self::view_width_for_monitor(monitor, cfg);
            if vw == 0 {
                return;
            }
            let dw = monitor
                .workspace()
                .map(|w| Self::workspace_default_width(w, vw, cfg))
                .unwrap_or_else(|| Self::effective_column_width(1, vw, cfg));
            (vw, dw)
        };
        // Keep the 50 px minimum where it fits within the 95% cap.
        let max_w = ((view_width as f32) * 0.95).round() as i32;
        let min_w = (((view_width as f32) * 0.10).round().max(50.0) as i32).min(max_w);
        let delta_px = ((view_width as f32) * (delta_percent as f32) / 100.0).round() as i32;

        if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            if let Some(focus_col) = monitor.focus_column {
                if let Some(workspace) = monitor.workspace_mut() {
                    if let Some(column) = workspace.columns.get_mut(focus_col) {
                        let current = column.resolved_width(default_col_w);
                        let new_w = current.saturating_add(delta_px).clamp(min_w, max_w) as u32;
                        column.set_width(Some(new_w));
                        self.reveal_focused_column(focused_output);
                    }
                }
            }
        }
        self.apply_layout_for_monitor(focused_output, backend);
    }

    /// Resize the focused tile's height inside its column by a percentage of
    /// the column's available vertical space. Adjusts `Tile.height_weight`
    /// proportionally and re-normalises the column so weights remain within
    /// reasonable bounds. No-op when the focused column has fewer than two
    /// visible tiles (single tile already owns 100% of the column).
    pub fn resize_focused_tile_height_by_percent(
        &mut self,
        delta_percent: i32,
        backend: &BackendHandle,
    ) {
        let Some(focused_output) = self.monitors.focused_id() else {
            return;
        };

        let (focus_col_idx, focus_wid) = {
            let Some(monitor) = self.monitors.get(&focused_output) else {
                return;
            };
            let Some(col) = monitor.focus_column else {
                return;
            };
            let Some(wid) = monitor.focus_window else {
                return;
            };
            (col, wid)
        };

        let has_requested_height = self
            .monitors
            .get(&focused_output)
            .and_then(|monitor| monitor.workspace())
            .and_then(|workspace| workspace.columns.get(focus_col_idx))
            .map_or(false, |column| {
                column.tiles.len() >= 2
                    && column.tiles.iter().any(|tile| {
                        tile.preferred_height.is_some()
                            || tile.height_proportion.is_some()
                            || tile.height_preset_idx.is_some()
                    })
            });
        if has_requested_height {
            // Explicit requests take priority over weights. Reuse the shared
            // owner/current-size path instead of changing an invisible weight.
            self.set_tiled_window_height_for(
                focus_wid,
                SizeChange::AdjustProportion(delta_percent.saturating_mul(1_000)),
                backend,
            );
            return;
        }

        if let Some(monitor) = self.monitors.get_mut(&focused_output) {
            if let Some(workspace) = monitor.workspace_mut() {
                if let Some(column) = workspace.columns.get_mut(focus_col_idx) {
                    if column.tiles.len() < 2 {
                        return; // nothing to redistribute
                    }
                    // Convert delta % into a weight delta. The column weight
                    // total is roughly tiles.len() (defaults are 1.0 each),
                    // so a 5% delta maps to (tiles.len() / 100) * 5 weight.
                    let count = column.tiles.len() as f32;
                    let weight_delta = (count * (delta_percent as f32) / 100.0).max(-0.9).min(0.9);

                    if let Some(focused_tile) =
                        column.tiles.iter_mut().find(|t| t.window_id == focus_wid)
                    {
                        focused_tile.height_weight =
                            (focused_tile.height_weight + weight_delta).clamp(0.1, 10.0);
                    }
                }
            }
        }
        self.apply_layout_for_monitor(focused_output, backend);
    }

    /// Move the entire focused column (with all of its tiles) onto the
    /// active workspace of the monitor in the given direction. The column
    /// is appended to the destination workspace, focus follows along, and
    /// both monitors are re-laid out. No-op when no monitor exists in the
    /// requested direction.
    pub fn move_column_to_monitor(&mut self, direction: ScrollDirection, backend: &BackendHandle) {
        let target = match direction {
            ScrollDirection::Left => monitor_actions::MonitorTarget::Left,
            ScrollDirection::Right => monitor_actions::MonitorTarget::Right,
        };
        self.move_column_to_monitor_action(&target, backend);
    }

    // -------------------------------------------------------------------------
    // Niri-parity: move the focused column vertically between workspaces
    // -------------------------------------------------------------------------

    // -------------------------------------------------------------------------
    // Niri-parity: workspace move/swap (reorder the workspace stack)
    // -------------------------------------------------------------------------

    // -------------------------------------------------------------------------
    // Item 6 — focus_workspace_relative
    // -------------------------------------------------------------------------

    /// niri `focus-workspace-down` (`Next`) / `focus-workspace-up` (`Previous`): switch
    /// to the workspace below / above the active one.  Nothing happens at the top and
    /// at the bottom (niri does not wrap).
    pub fn focus_workspace_relative(
        &mut self,
        direction: WorkspaceDirection,
        backend: &BackendHandle,
    ) {
        // wiri `unified-grid` rule 5: this is the chordable vertical focus arrow, so
        // remember where it started before the row changes.
        self.note_grid_vertical(matches!(direction, WorkspaceDirection::Previous), false);
        let target = self.monitors.focused().and_then(|monitor| {
            monitor.workspace_next_to(
                monitor.active_workspace,
                matches!(direction, WorkspaceDirection::Next),
            )
        });
        if let Some(id) = target {
            self.switch_workspace(id, backend);
        }
    }

    // -------------------------------------------------------------------------
    // Item 7 — maintain_empty_workspace
    // -------------------------------------------------------------------------

    /// Restore all tiled windows to their original positions and styles.
    /// Called on graceful shutdown so the user gets their layout back instead
    /// of windows frozen in the wiri tile positions.
    pub fn restore_all(&mut self, backend: &BackendHandle) {
        self.cancel_composited_transitions(backend);
        self.remember_scratchpad();
        self.native_clips.restore_all();
        self.recent_reset();
        use windows::Win32::Foundation::HWND;
        use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
        use windows::Win32::UI::Controls::MARGINS;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, HWND_NOTOPMOST, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        };

        info!(
            "Restoring {} windows to original positions/styles",
            self.original_bounds.len()
        );
        // From here on no layout pass runs: it would hide the windows of the other
        // workspaces again before the process is gone.
        self.shut_down = true;

        // The overlay windows go, and the windows get DWM's own corners back.
        self.clear_decorations();
        let rounded: Vec<WindowId> = self
            .applied_state
            .iter()
            .filter(|(_, st)| st.corner != CORNER_UNSET && st.corner != CORNER_NOT_ASKED)
            .map(|(id, _)| *id)
            .collect();
        for id in rounded {
            self.apply_corner_for_window(id.as_isize(), 0);
        }

        // The shell must not go on believing that a window is fullscreen (and keep the
        // taskbar away) when wiri is gone.
        for window_id in &self.fullscreen_windows {
            crate::backend::taskbar::mark_fullscreen(window_id.as_isize(), false);
        }

        for (id, state) in self.edge_states.drain() {
            if matches!(state, EdgeState::Minimizing | EdgeState::Auto) {
                BackendHandle::restore_edge_window(id.as_isize());
            }
        }
        self.edge_minimums.clear();
        // Show every window wiri hid (inactive workspaces, the fullscreen
        // cover-up, parked columns are merely moved).  Before this a quit with
        // another workspace active left those windows hidden for good.
        let mut shown: HashSet<isize> = HashSet::new();
        for window_id in self.tiled_windows.keys() {
            let _ = backend.show_window(window_id.as_isize(), true);
            shown.insert(window_id.as_isize());
        }
        for hidden in crate::backend::hidden::snapshot() {
            if shown.insert(hidden.hwnd) {
                let _ = backend.show_window(hidden.hwnd, true);
            }
        }
        crate::backend::hidden::restore_all_hidden();

        // Restore styles first (un-strips frames if strip_frame was enabled)
        for (window_id, &orig_style) in &self.saved_styles {
            if crate::window::source_placement_bound(window_id.as_isize()) {
                continue;
            }
            let hwnd = HWND(window_id.as_isize() as *mut std::ffi::c_void);
            unsafe {
                SetWindowLongW(hwnd, GWL_STYLE, orig_style as i32);
                if let Some(&orig_ex) = self.saved_ex_styles.get(window_id) {
                    SetWindowLongW(hwnd, GWL_EXSTYLE, orig_ex as i32);
                }
                // Reset DWM frame inset (default 0 margins).
                let m = MARGINS {
                    cxLeftWidth: 0,
                    cxRightWidth: 0,
                    cyTopHeight: 0,
                    cyBottomHeight: 0,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
                // Force frame recalc.
                let _ = SetWindowPos(
                    hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }

        // Restore original bounds (plain GetWindowRect rectangles, so no
        // shadow-margin compensation).  Windows that no longer exist are skipped.
        // A window whose original place is off every screen is rescued into the middle of
        // one; several of them are cascaded instead of stacked on one another.
        let work_areas: Vec<Rect> = self.monitors.values().map(|m| m.work_area).collect();
        let mut originals: Vec<(WindowId, Rect)> = self
            .original_bounds
            .iter()
            .map(|(id, rect)| (*id, *rect))
            .collect();
        originals.sort_by_key(|(id, _)| id.as_isize());
        let mut rescued = 0usize;
        for (window_id, rect) in originals {
            let target = restorable_bounds(rect, &work_areas, rescued);
            if target != rect {
                rescued += 1;
            }
            let _ = backend.restore_window_rect(window_id.as_isize(), target);
        }
        // Everything is back where it was: nothing is left to remember for the next run.
        crate::backend::hidden::clear_originals();
    }

    // -------------------------------------------------------------------------
    // Item 1 — focus_previous_window (niri alt-tab)
    // -------------------------------------------------------------------------

    /// Focus the second-most-recently-used window on the focused monitor ("alt-tab back").
    /// Reads `focus_ring.previous()` from the focused monitor, locates that window
    /// across all workspaces, updates focus state, and re-applies layout.
    /// The raw HWND of the window the focused output has focused, if Wiri manages it.
    pub fn focused_window_hwnd(&self) -> Option<isize> {
        let output = self.monitors.focused_id()?;
        let wid = self.monitors.get(&output)?.focus_window?;
        self.tiled_windows.get(&wid).map(|w| w.hwnd)
    }

    pub fn focus_previous_window(&mut self, backend: &BackendHandle) {
        self.focus_previous_with_debounce(750, backend);
    }

    // -------------------------------------------------------------------------
    // Item 2 — toggle_always_on_top_for_focused
    // -------------------------------------------------------------------------

    /// Toggle HWND_TOPMOST / HWND_NOTOPMOST for the currently focused window.
    /// Tracks per-window topmost state in `self.always_on_top`.
    pub fn toggle_always_on_top_for_focused(&mut self, _backend: &BackendHandle) {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };

        let focused_output = match self.monitors.focused_id() {
            Some(o) => o,
            None => return,
        };
        let wid = match self
            .monitors
            .get(&focused_output)
            .and_then(|m| m.focus_window)
        {
            Some(id) => id,
            None => return,
        };
        let hwnd_raw = match self.tiled_windows.get(&wid).map(|w| w.hwnd) {
            Some(h) => h,
            None => return,
        };

        let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;

        if self.always_on_top.contains(&wid) {
            // Currently topmost — demote to normal.
            self.always_on_top.remove(&wid);
            unsafe {
                let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            }
            debug!("Cleared always-on-top for window {}", wid);
        } else {
            // Not topmost — elevate.
            self.always_on_top.insert(wid);
            unsafe {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
            }
            debug!("Set always-on-top for window {}", wid);
        }
    }

    /// Query whether a window is currently pinned as always-on-top.
    pub fn is_always_on_top(&self, window_id: WindowId) -> bool {
        self.always_on_top.contains(&window_id)
    }

    // -------------------------------------------------------------------------
    // Item 3 — auto_tile_threshold setter / getter
    // -------------------------------------------------------------------------

    /// Set the column-count threshold above which an auto-tile notice is emitted
    /// (and in a future release, the overview zoom will auto-engage).
    /// Pass `None` to disable the threshold.
    pub fn set_auto_tile_threshold(&mut self, threshold: Option<usize>) {
        self.auto_tile_threshold = threshold;
    }

    /// Return the current auto-tile threshold, or `None` if disabled.
    pub fn auto_tile_threshold(&self) -> Option<usize> {
        self.auto_tile_threshold
    }

    /// Item 4 — return the current auto-tile zoom factor (None = not engaged).
    pub fn auto_tile_zoom(&self) -> Option<f64> {
        self.auto_tile_zoom
    }

    // -------------------------------------------------------------------------
    // Item 3 — PiP corner snap
    // -------------------------------------------------------------------------

    /// Item 3 — Snap the focused floating window to a corner of its monitor's
    /// work area.
    ///
    /// If the focused window is in `floating_windows`, its bounds are looked up
    /// from `tiled_windows`, a snapped rect is computed via `FloatManager`-
    /// compatible math, and `backend.set_window_position` is called.  If the
    /// window is not floating or no focused window exists, this is a no-op.
    pub fn snap_floating_to_corner(
        &mut self,
        corner: crate::layout::floating::FloatingCorner,
        backend: &BackendHandle,
    ) {
        // Find the focused window.
        let focused_wid = match self
            .monitors
            .focused_id()
            .and_then(|oid| self.monitors.get(&oid))
            .and_then(|m| m.focus_window)
        {
            Some(w) => w,
            None => {
                debug!("snap_floating_to_corner: no focused window");
                return;
            }
        };

        // Only operate on floating windows.
        if !self.floating_windows.contains(&focused_wid) {
            debug!(
                "snap_floating_to_corner: focused window {:?} is not floating",
                focused_wid
            );
            return;
        }

        // Gather current bounds and work area.
        let win_info = match self.tiled_windows.get(&focused_wid) {
            Some(i) => i.clone(),
            None => return,
        };
        let win_size = win_info.bounds.size;

        // Find the monitor that owns this output to get the work area.
        let work_rect = match self
            .monitors
            .focused_id()
            .and_then(|oid| self.monitors.get(&oid))
        {
            Some(m) => m.work_area,
            None => return,
        };

        // Compute the snapped rect (margin=24 from each edge).
        use crate::layout::floating::FloatingCorner;
        let margin: i32 = 24;
        let (x, y) = match corner {
            FloatingCorner::TopLeft => (work_rect.loc.x + margin, work_rect.loc.y + margin),
            FloatingCorner::TopRight => (
                work_rect.loc.x + work_rect.size.w as i32 - win_size.w as i32 - margin,
                work_rect.loc.y + margin,
            ),
            FloatingCorner::BottomLeft => (
                work_rect.loc.x + margin,
                work_rect.loc.y + work_rect.size.h as i32 - win_size.h as i32 - margin,
            ),
            FloatingCorner::BottomRight => (
                work_rect.loc.x + work_rect.size.w as i32 - win_size.w as i32 - margin,
                work_rect.loc.y + work_rect.size.h as i32 - win_size.h as i32 - margin,
            ),
            FloatingCorner::Center => (
                work_rect.loc.x + (work_rect.size.w as i32 - win_size.w as i32) / 2,
                work_rect.loc.y + (work_rect.size.h as i32 - win_size.h as i32) / 2,
            ),
        };
        let snapped = Rect::new(x, y, win_size.w, win_size.h);

        debug!(
            "snap_floating_to_corner: moving {:?} to ({},{}) {:?}",
            focused_wid, x, y, corner
        );
        let _ = backend.set_window_position(
            focused_wid.as_isize(),
            snapped,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        );
        // Update cached rect in applied_state so the next layout pass does not
        // immediately re-position the window back to its old location.
        self.applied_state
            .entry(focused_wid)
            .or_insert_with(AppliedState::unset)
            .rect = snapped;
    }

    // -------------------------------------------------------------------------
    // Item 4 — focus_workspace_named
    // -------------------------------------------------------------------------

    /// Switch to a workspace identified by its KDL config name. Names are global,
    /// so the destination keeps its own output: a local key is never replayed on
    /// the monitor that happened to be focused.
    /// Logs a warning and returns silently when the name is not found.
    pub fn focus_workspace_named(&mut self, name: &str, backend: &BackendHandle) {
        self.focus_workspace_ref(&crate::input::WorkspaceRef::Name(name.to_string()), backend);
    }

    /// Focus the current owner of an ID/name, or a visible index on this output.
    pub fn focus_workspace_ref(
        &mut self,
        reference: &crate::input::WorkspaceRef,
        backend: &BackendHandle,
    ) {
        use tracing::warn;
        let Some(source) = self.monitors.focused_id() else {
            return;
        };
        let Some((output, id)) = self.resolve_workspace_reference(source, reference) else {
            warn!(?reference, "workspace reference not found");
            return;
        };
        let same_output = source == output;
        let id = if same_output {
            self.auto_back_and_forth(id)
        } else {
            id
        };
        if !same_output {
            self.set_focused_output(output);
            let window = self
                .monitors
                .get(&output)
                .and_then(|monitor| monitor.workspaces.get(&id))
                .and_then(|workspace| {
                    workspace
                        .active_window
                        .filter(|window| workspace.find_window_column(*window).is_some())
                        .or_else(|| {
                            workspace
                                .columns
                                .iter()
                                .find_map(|column| column.tiles.first())
                                .map(|tile| tile.window_id)
                        })
                })
                .or_else(|| {
                    self.float_homes
                        .iter()
                        .filter(|(_, home)| home.output == output && home.workspace == id)
                        .max_by_key(|(_, home)| home.seq)
                        .map(|(window, _)| *window)
                });
            if let Some(window) = window {
                self.focus_action_window(window, backend);
                return;
            }
        }
        self.switch_workspace(id, backend);
    }

    /// niri `focus-workspace N` (1-based; a number past the last workspace is the
    /// last one).
    pub fn focus_workspace_number(&mut self, number: i32, backend: &BackendHandle) {
        let id = self.auto_back_and_forth(self.workspace_id_for_number(number));
        self.switch_workspace(id, backend);
    }

    /// niri's `workspace-auto-back-and-forth`: asking for the workspace the user is on
    /// goes back to the previous one instead (`input { workspace-auto-back-and-forth }`).
    fn auto_back_and_forth(&self, target: i32) -> i32 {
        let enabled = self
            .full_config
            .as_ref()
            .map_or(false, |c| c.input.workspace_auto_back_and_forth);
        match self.monitors.focused() {
            Some(monitor) if enabled && monitor.active_workspace == target => monitor
                .previous_workspace
                .filter(|previous| monitor.workspaces.contains_key(previous))
                .unwrap_or(target),
            _ => target,
        }
    }

    /// niri `focus-workspace-previous`: the workspace the user was on before this one
    /// (nothing happens when there is none, or it is gone).
    pub fn focus_workspace_last_visited(&mut self, backend: &BackendHandle) {
        let Some(monitor) = self.monitors.focused() else {
            return;
        };
        let Some(previous) = monitor
            .previous_workspace
            .filter(|p| *p != monitor.active_workspace && monitor.workspaces.contains_key(p))
        else {
            return;
        };
        self.switch_workspace(previous, backend);
    }

    // -------------------------------------------------------------------------
    // Item 5 — urgent-window API
    // -------------------------------------------------------------------------

    /// Set or reset urgency for a managed window without changing focus.
    /// Focused windows cannot become urgent. Both the hook registry and the
    /// engine view are updated before urgency-dependent rules are reevaluated.
    /// Returns false for an unmanaged window, leaving its state untouched.
    pub fn set_window_urgent(
        &mut self,
        window: WindowId,
        urgent: bool,
        backend: &BackendHandle,
    ) -> bool {
        if !self.tiled_windows.contains_key(&window) {
            return false;
        }
        let urgent = urgent && self.os_foreground != Some(window);
        crate::backend::hooks::set_urgent(window.as_isize(), urgent);
        if urgent {
            self.urgent_windows.insert(window);
        } else {
            self.urgent_windows.remove(&window);
        }
        // An explicit urgency request is not an activation request: refresh the
        // urgency-dependent rules without applying the window's activation policy.
        if self.rule_flags.urgency {
            self.reevaluate_window_rules(window, backend);
        }
        self.refresh_rule_effects(window, backend);
        true
    }

    /// Mark a window as urgent (e.g. after receiving a WM_FLASHWINDOW notification).
    pub fn mark_urgent(&mut self, window_id: WindowId) {
        self.urgent_windows.insert(window_id);
    }

    /// Clear the urgent flag for a window.
    pub fn clear_urgent(&mut self, window_id: WindowId) {
        self.urgent_windows.remove(&window_id);
    }

    /// Query whether a window is currently flagged as urgent.
    pub fn is_urgent(&self, window_id: WindowId) -> bool {
        self.urgent_windows.contains(&window_id)
    }

    /// Sweep the WinEvent-driven urgent registry in `backend::hooks` and sync
    /// the engine's `urgent_windows` set to match.
    ///
    /// We replace the entire set on each call rather than merge, so that
    /// windows whose urgency the hook has already cleared (e.g. user focused
    /// them) are dropped from the engine view too.
    pub fn refresh_urgent_states(&mut self) {
        let raw: Vec<isize> = crate::backend::hooks::urgent_hwnds();
        self.urgent_windows = raw.into_iter().map(WindowId::new).collect();
    }
}

impl Default for TilingEngine {
    fn default() -> Self {
        Self::new(LayoutConfig::default())
    }
}

/// Where to put a window back when wiri lets go of it.
///
/// Normally that is the rectangle it had when wiri first saw it.  But a window
/// that an earlier wiri run (one that was killed, or crashed, before it could
/// restore anything) left parked below the screen is first seen *there*, and
/// "restoring" it to where it already is would leave it lost.  A rectangle with
/// less than 64x64 px on any work area is therefore replaced by one centred on
/// the first work area, at most 70% of its size.
///
/// `nth` counts the windows that had to be rescued before this one (0 for the first): each
/// is shifted 32 px right and down from the one before (eight steps, then it starts over),
/// so a whole desktop of rescued windows is not one pile.
fn restorable_bounds(original: Rect, work_areas: &[Rect], nth: usize) -> Rect {
    const MIN_VISIBLE: i32 = 64;
    const CASCADE_PX: i32 = 32;
    const CASCADE_STEPS: usize = 8;
    let overlap = |a_start: i32, a_end: i32, b_start: i32, b_end: i32| {
        a_end.min(b_end) - a_start.max(b_start)
    };
    let usable = work_areas.iter().any(|wa| {
        overlap(original.loc.x, original.right(), wa.loc.x, wa.right()) >= MIN_VISIBLE
            && overlap(original.loc.y, original.bottom(), wa.loc.y, wa.bottom()) >= MIN_VISIBLE
    });
    let Some(wa) = work_areas.first() else {
        return original;
    };
    if usable {
        return original;
    }
    let w = original.size.w.min(wa.size.w * 7 / 10).max(200);
    let h = original.size.h.min(wa.size.h * 7 / 10).max(150);
    let step = (nth % CASCADE_STEPS) as i32 * CASCADE_PX;
    // The centred position, moved down and right but never off the work area.
    let x = (wa.loc.x + (wa.size.w as i32 - w as i32) / 2 + step).min(wa.right() - w as i32);
    let y = (wa.loc.y + (wa.size.h as i32 - h as i32) / 2 + step).min(wa.bottom() - h as i32);
    Rect::new(x.max(wa.loc.x), y.max(wa.loc.y), w, h)
}

/// True when `now` is not what was `last` noted; `last` follows `now`.
fn workspace_changed(last: &mut Option<(OutputId, i32)>, now: Option<(OutputId, i32)>) -> bool {
    if *last == now {
        false
    } else {
        *last = now;
        true
    }
}

#[cfg(test)]
mod tests;
