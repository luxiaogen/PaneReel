//! Overview commands act on the normal workspace model, never on thumbnail HWNDs.
use super::{AppliedState, BackendHandle, TilingEngine};
use crate::overlay::overview_pointer::DropTarget;
use crate::utils::{OutputId, Point, WindowId};

impl TilingEngine {
    pub(super) fn refresh_overview_sources(&mut self, backend: &BackendHandle) {
        let Some(sink) = self.thumbnail_overview.clone() else {
            return;
        };
        let mut sources: Vec<_> = self
            .monitors
            .values()
            .flat_map(|m| m.workspaces.values().chain(m.pins.iter().flatten()))
            .flat_map(|ws| &ws.columns)
            .flat_map(|c| {
                c.visible_tile_indices()
                    .into_iter()
                    .map(|i| c.tiles[i].window_id)
            })
            .collect();
        sources.extend(
            self.float_homes
                .iter()
                .filter(|(wid, h)| {
                    self.monitors.get(&h.output).is_some()
                        && !self.parked(**wid)
                        && !self.is_minimized(**wid)
                })
                .map(|(id, _)| *id),
        );
        sink.retain_windows(&sources);
        for wid in sources {
            sink.register(wid, wid.as_isize());
            if self.applied_state.get(&wid).is_none_or(|s| !s.visible) {
                let _ = backend.show_window(wid.as_isize(), true);
                self.applied_state
                    .entry(wid)
                    .or_insert_with(AppliedState::unset)
                    .visible = true;
            }
        }
    }

    pub(super) fn switch_workspace_in_overview(
        &mut self,
        workspace: i32,
        backend: &BackendHandle,
    ) -> bool {
        if !self.is_overview() || self.thumbnail_overview.is_none() {
            return false;
        }
        let Some(output) = self.monitors.focused_id() else {
            return true;
        };
        if self.unified_grid_for(output) {
            // panereel `unified-grid`: a row change inside the zoomed-out view is the same
            // vertical move as in the normal view, so it carries the monitor's one camera
            // across and lands on the column under it (rule 3). Without the carry the
            // whole overview would jump in x to the row's own remembered offset.
            self.unified_switch_workspace(output, workspace);
        } else if let Some(m) = self.monitors.get_mut(&output) {
            m.switch_workspace(workspace);
        }
        // Do not hide sources or slide real application HWNDs under the camera.
        self.apply_layout_for_monitor(output, backend);
        true
    }

    pub(super) fn browse_overview(&mut self, delta: Point, backend: &BackendHandle) {
        if let Some(output) = self.overview_camera.output {
            self.browse_overview_on(output, delta, backend);
        }
    }

    pub(super) fn browse_overview_on(
        &mut self,
        output: OutputId,
        delta: Point,
        backend: &BackendHandle,
    ) {
        let Some(monitor) = self.monitors.get(&output) else {
            return;
        };
        if self.overview_camera.closing {
            return;
        }
        let shared = self
            .unified_grid_for(output)
            .then(|| self.camera_offset(output));
        let mut limits = (0, 0);
        for (&id, ws) in &monitor.workspaces {
            let cfg = self.effective_config_for_workspace(output, id);
            let width = Self::view_width_for_monitor(monitor, cfg);
            let column = Self::workspace_default_width(ws, width, cfg);
            let scroll = shared.unwrap_or(ws.scroll_offset.x);
            limits.0 = limits.0.min(-scroll);
            limits.1 = limits
                .1
                .max(ws.total_width(column, cfg.column_gap) - width - scroll);
        }
        let zoom = self.overview_zoom();
        let active = self.overview_camera_target(output).unwrap_or_default();
        let camera = &mut self.overview_camera;
        let primary = camera.output == Some(output);
        let current = if primary {
            (camera.browse_x, camera.render_index)
        } else {
            camera
                .secondary_browse
                .get(&output)
                .copied()
                .unwrap_or((0, active))
        };
        let position = crate::layout::overview_geometry::browse(
            monitor.work_area,
            zoom,
            monitor.workspaces.len(),
            current,
            delta,
            limits,
        );
        if primary {
            (camera.browse_x, camera.render_index) = position;
            camera.pan = None;
            camera.browsing = Some((monitor.active_workspace, monitor.focus_window));
        } else {
            camera.secondary_browse.insert(output, position);
        }
        self.apply_layout_for_monitor(output, backend);
    }

    pub(super) fn overview_scroll_view(&mut self, delta: i32, backend: &BackendHandle) {
        if self.overview_options().free_scroll {
            self.browse_overview(Point::new(delta, 0), backend);
            return;
        }
        let delta = (delta as f64 / self.overview_zoom().max(0.01)).round() as i32;
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        let cfg = self.effective_config(output).clone();
        if let Some(m) = self.monitors.get_mut(&output) {
            let width = Self::view_width_for_monitor(m, &cfg);
            let col_width = m
                .workspace()
                .map(|ws| Self::workspace_default_width(ws, width, &cfg))
                .unwrap_or(1);
            if let Some(ws) = m.workspace_mut() {
                ws.scroll_offset.x = ws.scroll_offset.x.saturating_add(delta);
                ws.clamp_scroll(col_width, cfg.column_gap, width);
            }
        }
        self.apply_layout_for_monitor(output, backend);
    }

    /// Insert a new empty workspace at the visible place `before` names (`None`: below the
    /// last one). Workspaces are stable objects: their names, IPC ids, floating homes,
    /// minimized slots and remembered activity are all keyed by the workspace key, so
    /// nothing is rotated. The new object gets a fresh key and only the visible order moves.
    fn insert_overview_workspace(&mut self, output: OutputId, before: Option<i32>) -> Option<i32> {
        let m = self.monitors.get_mut(&output)?;
        let index = match before {
            Some(id) => m.workspace_ids().iter().position(|w| *w == id)?,
            None => m.workspace_ids().len(),
        };
        let id = m.next_workspace_id();
        if m.workspaces.contains_key(&id) {
            return None;
        }
        m.insert_workspace(id, crate::layout::Workspace::new());
        m.move_workspace_to_position(id, index);
        Some(id)
    }

    pub(super) fn overview_drop_window(
        &mut self,
        window: WindowId,
        target: DropTarget,
        backend: &BackendHandle,
    ) {
        if self.scratchpad.contains_key(&window) {
            return;
        }
        let source = self
            .locate_window(window)
            .map(|(o, w, _)| (o, w))
            .or_else(|| {
                self.float_homes
                    .get(&window)
                    .map(|h| (h.output, h.workspace))
            });
        let Some((output, _)) = source else {
            return;
        };
        let destination = match target {
            DropTarget::Workspace(id) | DropTarget::Card(id, _)
                if self
                    .monitors
                    .get(&output)
                    .is_some_and(|m| m.workspaces.contains_key(&id)) =>
            {
                id
            }
            DropTarget::Workspace(_) | DropTarget::Card(_, _) => return,
            DropTarget::InsertBefore(before) => {
                match self.insert_overview_workspace(output, before) {
                    Some(id) => id,
                    None => return,
                }
            }
        };
        if let Some(home) = self.float_homes.get_mut(&window) {
            home.workspace = destination;
        } else {
            let Some((_, source, _)) = self.locate_window(window) else {
                return;
            };
            let placement = match target {
                DropTarget::Card(_, card)
                    if card.anchor() != window
                        && self
                            .locate_window(card.anchor())
                            .is_some_and(|(o, w, _)| o == output && w == destination) =>
                {
                    Some(card)
                }
                DropTarget::Card(_, _) => return,
                _ => None,
            };
            if source != destination || placement.is_some() {
                let slot = self
                    .monitors
                    .get(&output)
                    .and_then(|m| m.workspaces.get(&source))
                    .and_then(|ws| ws.slot_of(window));
                let Some(slot) = slot else {
                    return;
                };
                if let Some(m) = self.monitors.get_mut(&output) {
                    m.remove_window(window);
                    let dest = m.workspaces.entry(destination).or_default();
                    if let Some(card) = placement {
                        dest.insert_at_card(slot, card);
                    } else {
                        dest.insert_slot_after_active(slot);
                    }
                }
            }
        }
        self.monitors.set_focused(output);
        if let Some(m) = self.monitors.get_mut(&output) {
            m.switch_workspace(destination);
            m.set_focus(window);
        }
        self.sync_min_widths();
        self.refresh_float_presets();
        self.maintain_empty_workspace(output);
        self.apply_layout_for_monitor(output, backend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Column, Monitor, Tile, Workspace};
    use crate::overlay::MockThumbnailOverview;
    use crate::utils::Rect;
    fn engine() -> (TilingEngine, OutputId) {
        let output = OutputId::from_name("overview-input");
        let mut e = TilingEngine::new(Default::default());
        let mut m = Monitor::new(
            output,
            Rect::new(0, 0, 1366, 768),
            Rect::new(0, 0, 1366, 728),
        );
        for ws in 0..2 {
            let mut w = Workspace::new();
            for n in 1..3 {
                let mut col = Column::new();
                col.add_tile(Tile::new(WindowId::new(ws * 2 + n)));
                w.columns.push(col);
            }
            m.workspaces.insert(ws as i32, w);
        }
        m.set_focus(WindowId::new(1));
        e.monitors.insert(output, m);
        e.monitors.set_focused(output);
        e.install_thumbnail_overview(MockThumbnailOverview::new());
        (e, output)
    }
    #[test]
    fn card_drop_moves_to_another_row_and_rejects_a_missing_anchor() {
        use crate::layout::workspace::ColumnDrop;
        let (mut e, o) = engine();
        let b = BackendHandle::default_for_test();
        e.enter_overview(&b);
        let a = WindowId::new(1);
        let other = WindowId::new(3);
        e.overview_drop_window(
            a,
            DropTarget::Card(1, ColumnDrop::Stack(WindowId::new(99))),
            &b,
        );
        assert_eq!(e.locate_window(a).unwrap().1, 0);
        e.overview_drop_window(a, DropTarget::Card(1, ColumnDrop::Stack(other)), &b);
        assert_eq!(e.locate_window(a), e.locate_window(other));
        e.overview_drop_window(a, DropTarget::Card(1, ColumnDrop::Before(other)), &b);
        assert_eq!(e.locate_window(a), Some((o, 1, 0)));
        assert_eq!(e.locate_window(other), Some((o, 1, 1)));
        assert!(e.is_overview());
    }

    #[test]
    fn drag_to_existing_workspace_retains_window_slot_and_overview() {
        let (mut e, o) = engine();
        let b = BackendHandle::default_for_test();
        e.enter_overview(&b);
        e.overview_drop_window(WindowId::new(1), DropTarget::Workspace(1), &b);
        assert_eq!(e.locate_window(WindowId::new(1)).unwrap().1, 1);
        assert_eq!(e.monitors.get(&o).unwrap().active_workspace, 1);
        assert!(e.is_overview());
    }
    /// The visible 0-based place of the workspace `window` is on.
    fn place_of(e: &TilingEngine, o: OutputId, window: isize) -> usize {
        let (_, workspace, _) = e.locate_window(WindowId::new(window)).unwrap();
        let ids = e.monitors.get(&o).unwrap().workspace_ids();
        ids.iter().position(|id| *id == workspace).unwrap()
    }
    #[test]
    fn insertion_above_between_and_below_preserves_order_and_selection() {
        // The dropped window ends alone on the new workspace at the requested visible
        // place; the old workspaces keep their keys and their relative order.
        for (before, expected) in [(Some(0), 0), (Some(1), 1), (None, 2)] {
            let (mut e, o) = engine();
            let b = BackendHandle::default_for_test();
            e.enter_overview(&b);
            e.overview_drop_window(WindowId::new(1), DropTarget::InsertBefore(before), &b);
            assert_eq!(place_of(&e, o, 1), expected);
            assert_eq!(
                e.monitors.get(&o).unwrap().focus_window,
                Some(WindowId::new(1))
            );
            // Window 3 stays on workspace key 1; window 2 stays on workspace key 0.
            assert_eq!(e.locate_window(WindowId::new(2)).unwrap().1, 0);
            assert_eq!(e.locate_window(WindowId::new(3)).unwrap().1, 1);
            assert_eq!(place_of(&e, o, 3), if before.is_some() { 2 } else { 1 });
            assert!(e.is_overview());
        }
    }
    #[test]
    fn overview_refresh_tracks_windows_opened_closed_and_tabs_selected_by_binds() {
        let (mut e, o) = engine();
        let b = BackendHandle::default_for_test();
        let sink = MockThumbnailOverview::new();
        e.install_thumbnail_overview(sink.clone());
        e.enter_overview(&b);
        assert_eq!(sink.registered_count(), 4);
        let m = e.monitors.get_mut(&o).unwrap();
        m.remove_window(WindowId::new(1));
        let mut c = Column::new();
        c.add_tile(Tile::new(WindowId::new(10)));
        m.workspace_mut().unwrap().columns.push(c);
        e.apply_layout_for_monitor(o, &b);
        assert_eq!(sink.registered_count(), 4);
        assert!(sink.last_dst_rect(WindowId::new(1)).is_none());
        assert!(sink.last_dst_rect(WindowId::new(10)).is_some());
        assert!(e.is_overview());
    }
    #[test]
    fn workspace_insertion_keeps_names_ids_and_activity_with_their_workspace() {
        let (mut e, o) = engine();
        for (id, name) in [(0, "first"), (1, "second")] {
            let m = e.monitors.get_mut(&o).unwrap();
            m.workspaces.get_mut(&id).unwrap().name = Some(name.into());
        }
        let (ipc0, ipc1) = {
            let m = e.monitors.get(&o).unwrap();
            (m.workspaces[&0].ipc_id, m.workspaces[&1].ipc_id)
        };
        let new = e.insert_overview_workspace(o, Some(0)).unwrap();
        assert!(new != 0 && new != 1);
        assert_eq!(e.workspace_name_on(o, new), None);
        assert_eq!(e.workspace_name_on(o, 0).as_deref(), Some("first"));
        assert_eq!(e.workspace_name_on(o, 1).as_deref(), Some("second"));
        let m = e.monitors.get(&o).unwrap();
        // Only the visible order changed; each workspace keeps its key and IPC id.
        assert_eq!(m.workspace_ids(), vec![new, 0, 1]);
        assert_eq!(m.workspaces[&0].ipc_id, ipc0);
        assert_eq!(m.workspaces[&1].ipc_id, ipc1);
        assert!(m.workspaces[&new].ipc_id != ipc0 && m.workspaces[&new].ipc_id != ipc1);
        assert_eq!(m.active_workspace, 0);
        assert_eq!(e.insert_overview_workspace(o, Some(99)), None);
    }
    #[test]
    fn leaving_the_overview_drops_an_empty_workspace_left_behind_in_the_middle() {
        let (mut e, o) = engine();
        let b = BackendHandle::default_for_test();
        {
            let m = e.monitors.get_mut(&o).unwrap();
            m.insert_workspace(5, Workspace::new());
            m.move_workspace_to_position(5, 1);
            m.switch_workspace(5);
            assert_eq!(m.workspace_ids(), vec![0, 5, 1]);
        }
        e.enter_overview(&b);
        // Walking away inside the overview keeps the (now inactive) empty workspace, so the
        // stack does not jump under the pointer while the camera is up.
        e.switch_workspace(0, &b);
        assert!(e.monitors.get(&o).unwrap().workspaces.contains_key(&5));
        e.exit_overview(&b);
        e.tick_animations_with_backend(60_000, &b);
        assert!(!e.is_overview());
        let ids = e.monitors.get(&o).unwrap().workspace_ids();
        assert!(!ids.contains(&5), "{ids:?}");
        // Exactly one empty workspace remains, at the bottom.
        let m = e.monitors.get(&o).unwrap();
        assert_eq!(ids.len(), 3);
        assert!(m.workspaces[ids.last().unwrap()].columns.is_empty());
        assert_eq!(m.active_workspace, 0);
    }
    fn browsing_engine() -> (TilingEngine, OutputId) {
        let (mut e, o) = engine();
        let config =
            crate::config::parse_kdl_config(include_str!("../../../resources/panereel.kdl"))
                .unwrap();
        e.set_full_config(config);
        let m = e.monitors.get_mut(&o).unwrap();
        m.workspace_mut().unwrap().columns[0].set_width(Some(1100));
        (e, o)
    }
    #[test]
    fn browsing_previews_keeps_workspace_and_scroll_on_cancel() {
        let (mut e, o) = browsing_engine();
        let b = BackendHandle::default_for_test();
        e.enter_overview(&b);
        let before = e.workspace_overview_scene(o).0;
        e.browse_overview(Point::new(30, 100), &b);
        let after = e.workspace_overview_scene(o).0;
        assert_eq!(before[0].1.loc.y - after[0].1.loc.y, 100);
        assert_eq!(before[0].1.loc.x - after[0].1.loc.x, 30);
        let m = e.monitors.get(&o).unwrap();
        assert_eq!(m.active_workspace, 0);
        assert_eq!(m.workspace().unwrap().scroll_offset.x, 0);
        assert_eq!(e.overview_workspace_at(Point::new(600, 510)), Some((o, 1)));
        e.exit_overview(&b);
        assert_eq!(e.monitors.get(&o).unwrap().active_workspace, 0);
        assert_eq!(
            e.monitors
                .get(&o)
                .unwrap()
                .workspace()
                .unwrap()
                .scroll_offset
                .x,
            0
        );
        e.enter_overview(&b);
        assert_eq!(e.overview_camera.browse_x, 0);
        assert_eq!(e.overview_camera.render_index, 0.0);
    }

    #[test]
    fn reversing_a_close_keeps_the_browsed_scene_in_place() {
        let (mut e, o) = browsing_engine();
        let b = BackendHandle::default_for_test();
        e.set_animation_notifier(std::sync::Arc::new(tokio::sync::Notify::new()));
        e.enter_overview(&b);
        e.tick_animations_with_backend(60_000, &b);
        e.browse_overview(Point::new(30, 100), &b);
        e.exit_overview(&b);
        e.tick_animations_with_backend(30, &b);
        let closing = e.workspace_overview_scene(o).0;
        e.enter_overview(&b);
        assert_eq!(e.workspace_overview_scene(o).0, closing);
        e.tick_animations_with_backend(60_000, &b);
        assert_eq!(e.overview_camera.browse_x, 30);
        e.switch_workspace(1, &b);
        assert_eq!(e.overview_camera.browse_x, 0);
    }

    #[test]
    fn selecting_a_preview_after_panning_activates_its_workspace() {
        use crate::overlay::thumbnail_overview::OverviewCommand;
        let (mut e, o) = browsing_engine();
        let b = BackendHandle::default_for_test();
        e.enter_overview(&b);
        e.overview_command(OverviewCommand::Pan(30, 100), &b);
        e.overview_command(OverviewCommand::SelectWindow(WindowId::new(3)), &b);
        let monitor = e.monitors.get(&o).unwrap();
        assert_eq!(monitor.active_workspace, 1);
        assert_eq!(monitor.focus_window, Some(WindowId::new(3)));
        assert!(!e.is_overview());
    }

    #[test]
    fn right_scroll_and_normal_workspace_bind_keep_camera_open() {
        let (mut e, o) = engine();
        let b = BackendHandle::default_for_test();
        e.enter_overview(&b);
        e.overview_scroll_view(30, &b);
        assert_eq!(
            e.monitors
                .get(&o)
                .unwrap()
                .workspace()
                .unwrap()
                .scroll_offset
                .x,
            60
        );
        e.switch_workspace(1, &b);
        assert!(e.is_overview());
        assert_eq!(e.monitors.get(&o).unwrap().active_workspace, 1);
    }
}
