//! Monitor and window admission, native size limits, removal and shutdown.

use super::*;

/// Where to put a window back when panereel lets go of it.
///
/// Normally that is the rectangle it had when panereel first saw it.  But a window
/// that an earlier panereel run (one that was killed, or crashed, before it could
/// restore anything) left parked below the screen is first seen *there*, and
/// "restoring" it to where it already is would leave it lost.  A rectangle with
/// less than 64x64 px on any work area is therefore replaced by one centred on
/// the first work area, at most 70% of its size.
///
/// `nth` counts the windows that had to be rescued before this one (0 for the first): each
/// is shifted 32 px right and down from the one before (eight steps, then it starts over),
/// so a whole desktop of rescued windows is not one pile.
pub(super) fn restorable_bounds(original: Rect, work_areas: &[Rect], nth: usize) -> Rect {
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

impl TilingEngine {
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
        info!(target: ENGINE_LOG_TARGET,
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
                info!(target: ENGINE_LOG_TARGET,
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
        info!(target: ENGINE_LOG_TARGET, "Unregistering monitor {}", output_id);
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
            None => tracing::warn!(target: ENGINE_LOG_TARGET,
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
            debug!(target: ENGINE_LOG_TARGET, "add_window: {:?} is already managed", window_id);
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
        // A window that an earlier panereel run moved and left behind (it was killed, or crashed)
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
        // A window Windows itself made the foreground window is panereel's valid activation token.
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
            info!(target: ENGINE_LOG_TARGET, "Window {:?} started as floating (rule)", window_id);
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

        // A window that opens maximized or as big as its monitor (it was like that when panereel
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
    /// taken for the OS picking a replacement for what panereel just hid.
    pub(super) const HIDE_GRACE: std::time::Duration = std::time::Duration::from_millis(700);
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

    /// panereel has hidden `wid`: the layout cache now says it is not visible, and the moment is
    /// remembered.  A foreground report for a window that was hidden a moment ago is the OS
    /// picking a replacement for it, a later one is the user asking for the window (Alt+Tab
    /// or the taskbar, with `hide-method "cloak"`): see `sync_os_foreground`.
    pub(super) fn note_hidden(&mut self, wid: WindowId) {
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
    pub(super) fn sync_min_widths(&mut self) {
        self.sync_tile_limits(false);
    }

    /// Refresh output-relative limits, filling missing rule heights without replacing
    /// existing requests unless the caller explicitly resets them.
    pub(super) fn sync_tile_limits(&mut self, reset_heights: bool) {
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
                        // also contains panereel's border, which placement subtracts again.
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

    pub(super) fn native_limits(&self, window_id: WindowId) -> native_bounds::NativeBounds {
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
    pub(super) fn effective_window_limits(&self, window_id: WindowId) -> rules::RuleLimits {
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
            // Native limits may arrive on either side of MINIMIZEEND. Reflow
            // without undoing an edge pan or following a pin's remembered
            // neighbor once the restore has already finished.
            let strip_focused = self
                .monitors
                .get(&output)
                .is_some_and(|m| m.focus_column.is_some());
            if strip_focused && !self.edge_auto(query.window_id) {
                self.reveal_focused_column(output);
            }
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

    pub(super) fn get_target_output(&self, window: &WindowInfo) -> OutputId {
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

    // -------------------------------------------------------------------------
    // Item 7 — maintain_empty_workspace
    // -------------------------------------------------------------------------

    /// Restore all tiled windows to their original positions and styles.
    /// Called on graceful shutdown so the user gets their layout back instead
    /// of windows frozen in the panereel tile positions.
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

        info!(target: ENGINE_LOG_TARGET,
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
        // taskbar away) when panereel is gone.
        for window_id in &self.fullscreen_windows {
            crate::backend::taskbar::mark_fullscreen(window_id.as_isize(), false);
        }

        for (id, state) in self.edge_states.drain() {
            if matches!(state, EdgeState::Minimizing | EdgeState::Auto) {
                BackendHandle::restore_edge_window(id.as_isize());
            }
        }
        self.edge_minimums.clear();
        // Show every window panereel hid (inactive workspaces, the fullscreen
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
}
