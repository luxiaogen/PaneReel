//! Resolve tile geometry and apply it, including edge clipping and native minimization.

use super::*;

/// The rect to give a tile whose layout rect is `rect` while `view` is what is
/// on screen.  A tile that intersects the view keeps its rect.  One that lies
/// completely outside is parked at `park_y` (below every monitor) at the left
/// edge of the view, keeping its size, so that it is out of sight on every
/// monitor and its rect does not change while the strip is scrolled.
pub(super) fn parked_rect(rect: Rect, view: Rect, park_y: i32) -> Rect {
    if rect.intersects(view) {
        rect
    } else {
        Rect::new(view.loc.x, park_y, rect.size.w, rect.size.h)
    }
}

/// Preserve the column model. Only a real size limit on a partially
/// exposed tile calls for native minimization. Fully offscreen tiles park.
pub(super) fn clip_to_view(
    tile: Rect,
    view: Rect,
    minimum: (u32, u32),
    park_y: i32,
) -> Option<Rect> {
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
pub(super) enum EdgeState {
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
pub(super) enum EdgeAction {
    Place(Rect),
    Restore(Rect),
    Minimize,
    Hold,
}

impl EdgeState {
    pub(super) fn owns_minimize(self) -> bool {
        matches!(self, Self::Minimizing | Self::Auto | Self::Restoring)
    }
}

pub(super) fn edge_limits(native: (u32, u32), observed: (u32, u32)) -> (u32, u32) {
    (native.0.max(observed.0), native.1.max(observed.1))
}

pub(super) fn edge_inset(rect: Rect, minimum: (u32, u32), inset: i32) -> i32 {
    let spare = rect
        .size
        .w
        .saturating_sub(minimum.0.max(1))
        .min(rect.size.h.saturating_sub(minimum.1.max(1)));
    inset.min((spare / 2) as i32)
}

pub(super) fn edge_plan(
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
pub(super) fn refused_edge_minimum(target: Rect, view: Rect, actual: Rect) -> Option<(u32, u32)> {
    let wide = actual.size.w > target.size.w
        && (actual.loc.x < view.loc.x || actual.right() > view.right());
    let tall = actual.size.h > target.size.h
        && (actual.loc.y < view.loc.y || actual.bottom() > view.bottom());
    (wide || tall).then_some((
        if wide { actual.size.w } else { 0 },
        if tall { actual.size.h } else { 0 },
    ))
}

impl TilingEngine {
    pub(super) fn edge_auto(&self, id: WindowId) -> bool {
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

    pub(super) fn check_edge_resizes(&mut self, backend: &BackendHandle) {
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
            // END without a PaneReel restore request is a taskbar selection.
            self.edge_states.insert(id, EdgeState::Manual);
            // If the tile already fits this frame, reveal won't retarget an
            // old scroll. Don't let its next frame undo the user's selection.
            if let Some((output, _, _)) = self.locate_window(id) {
                self.animation
                    .cancel(&crate::layout::AnimationTarget::ScrollX(output));
            }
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
            info!(target: ENGINE_LOG_TARGET, "Floating window {:?} minimized", window_id);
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
        info!(target: ENGINE_LOG_TARGET, "Window {:?} minimized; the strip closes the gap", window_id);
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
        info!(target: ENGINE_LOG_TARGET, "Window {:?} restored into its column", window_id);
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

    pub(super) fn view_width_for_monitor(monitor: &Monitor, config: &LayoutConfig) -> i32 {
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
            // behind panereel's back, especially app-hosted terminal windows.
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
    pub(super) fn column_inputs(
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
    pub(super) fn workspace_default_width(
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

    pub fn apply_layout_for_monitor(&mut self, output_id: OutputId, backend: &BackendHandle) {
        self.apply_layout_for_monitor_with_activation(output_id, backend, true);
    }

    /// Size-only actions preserve the caller's native foreground. Other layout
    /// callers retain the normal once-per-target activation behavior.
    pub(super) fn apply_layout_for_monitor_with_activation(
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
                        info!(target: ENGINE_LOG_TARGET,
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
                    // panereel-painted outline on the lone tile).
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
                debug!(target: ENGINE_LOG_TARGET,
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
                        debug!(target: ENGINE_LOG_TARGET,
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

    /// Calculate window positions for a workspace.
    /// Supports per-column variable widths and overview zoom.
    ///
    /// Vertical space reserved by the existing tab-indicator placement adapter.
    pub(super) fn vertical_tab_indicator_space(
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
    pub(super) fn tiled_column_rendered_heights(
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
    pub(super) fn prepare_tiled_height_owner(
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
    pub(super) fn calculate_positions(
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
    pub(super) fn calculate_positions_bstack(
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
    pub(super) fn calculate_positions_spiral(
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
    pub(super) fn calculate_positions_in_section(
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

    pub(super) fn calculate_positions_at_zoom(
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
}
