//! Floating window registration, positioning and transitions to and from the strip.

use super::*;

impl TilingEngine {
    // =========================================================================
    // Floating windows: they belong to a workspace, stay above the tiles and
    // remember where they were
    // =========================================================================

    /// The (monitor, workspace) a floating window lives on.  A float without
    /// bookkeeping (it predates it, or a test filled the set directly) lives on the
    /// focused monitor's active workspace.
    pub(super) fn float_location(&self, window_id: WindowId) -> Option<(OutputId, i32)> {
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
    pub(super) fn touch_float(&mut self, window_id: WindowId) {
        let seq = self.next_float_seq();
        if let Some(home) = self.float_homes.get_mut(&window_id) {
            home.seq = seq;
        }
    }

    /// Start tracking `window_id` as a floating window of `workspace` on `output`.
    pub(super) fn register_float(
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
                position_history: crate::layout::floating_position::PositionHistory::new(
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
    pub(super) fn initial_float_rect(&self, window_id: WindowId, output_id: OutputId) -> Rect {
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
    pub(super) fn fit_rect_into(rect: Rect, work: Rect) -> Rect {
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
    pub(super) fn live_window_rect(window_id: WindowId) -> Option<Rect> {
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
    /// panereel last put it.
    pub(super) fn float_rect_of(&self, window_id: WindowId) -> Option<Rect> {
        Self::live_window_rect(window_id)
            .or_else(|| self.float_homes.get(&window_id).map(|h| h.rect))
    }

    /// Native observations and requested positions are separate: reading the HWND
    /// again can still see the previous asynchronous SetWindowPos. Only a changed
    /// backend observation replaces the requested home used by consecutive actions.
    pub(super) fn float_action_rect(
        &mut self,
        window_id: WindowId,
        backend: &BackendHandle,
    ) -> Option<Rect> {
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
    pub(super) fn reconcile_floats(&mut self, output_id: OutputId, backend: &BackendHandle) {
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
    pub(super) fn float_window(&mut self, window_id: WindowId, backend: &BackendHandle) {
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
                    crate::layout::floating_position::rescale_position(remembered, from, to)
                }
                _ => remembered,
            });
        let rect = match (remembered, work) {
            (Some(remembered), Some((work, scale))) => {
                crate::layout::floating_position::clamp_visible(remembered, work, scale)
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
        info!(target: ENGINE_LOG_TARGET, "Floating window {:?} at {:?}", window_id, rect);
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
    pub(in crate::layout) fn unfloat_window_with(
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
        info!(target: ENGINE_LOG_TARGET, "Un-floating window {:?}", window_id);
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
    pub(super) fn place_float(&mut self, window_id: WindowId, rect: Rect, backend: &BackendHandle) {
        self.place_float_rect(window_id, rect, false, backend);
    }

    pub(super) fn place_float_rect(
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
        // Native and rule bounds hold a float too, without a PaneReel tile border.
        let limits = self.effective_window_limits(window_id);
        let (w, h) = limits.clamp(rect.size.w, rect.size.h);
        let rect = Rect::new(rect.loc.x, rect.loc.y, w, h);
        let rect = match self
            .monitors
            .get(&output)
            .map(|m| (m.work_area, m.scale_factor))
        {
            Some((work, scale)) if partial => {
                crate::layout::floating_position::clamp_visible(rect, work, scale)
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
        if crate::layout::floating_position::blocked_by_move(id, moving) {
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
                Some(from) => {
                    crate::layout::floating_position::rescale_position(remembered, *from, work)
                }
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
        let rect = crate::layout::floating_position::resolve(rect, work, scale, x, y)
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
                        position_history: crate::layout::floating_position::PositionHistory::new(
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
                debug!(target: ENGINE_LOG_TARGET, "snap_floating_to_corner: no focused window");
                return;
            }
        };

        // Only operate on floating windows.
        if !self.floating_windows.contains(&focused_wid) {
            debug!(target: ENGINE_LOG_TARGET,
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

        debug!(target: ENGINE_LOG_TARGET,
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
}
