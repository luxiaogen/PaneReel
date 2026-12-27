//! Column movement, tile sizing, presets and stack operations.

use super::*;

impl TilingEngine {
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
        info!(target: ENGINE_LOG_TARGET, "swap_columns: {} ↔ {}", src_idx, dst_idx);
        self.apply_layout_for_monitor(oid, backend);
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
    pub(super) const PRESET_COLUMN_PROPORTIONS: [f64; 3] = [1.0 / 3.0, 0.5, 2.0 / 3.0];

    /// niri's default `preset-window-heights`: the same shares, of the column's height.
    pub(super) const PRESET_WINDOW_PROPORTIONS: [f64; 3] = [1.0 / 3.0, 0.5, 2.0 / 3.0];

    /// The narrowest column a size change makes.
    pub(super) const MIN_COLUMN_PX: i32 = 50;
    /// The widest one (niri has the same limit).
    pub(super) const MAX_COLUMN_PX: i32 = 100_000;

    pub(super) fn physical_size_change(change: SizeChange, scale: f64) -> SizeChange {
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
    pub(super) fn next_preset_index(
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
    pub(in crate::layout) fn apply_column_width_preset(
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

    /// Set the focused column's width to a fraction of the view (the older panereel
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
    pub(super) fn column_op_target(&self) -> Option<(OutputId, WindowId)> {
        let output = self.monitors.focused_id()?;
        let window = self.monitors.get(&output)?.focus_window?;
        Some((output, window))
    }

    /// After a column operation: the focus window stays where it is wherever its
    /// column went, so re-anchor the focus column, keep it in view and lay out.
    pub(super) fn finish_column_op(&mut self, output: OutputId, backend: &BackendHandle) {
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

    pub(super) fn consume_or_expel_window(&mut self, right: bool, backend: &BackendHandle) {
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
    pub(super) fn refresh_maximized_widths(&mut self, output_id: OutputId) {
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
}
