//! A monitor owns up to two one-column strips. They are never cloned into
//! ordinary workspaces. Reuse the strip's tab, sizing and restore semantics.
use super::*;
use crate::layout::Workspace;

impl Monitor {
    pub(crate) fn pin_index(&self, window: WindowId) -> Option<usize> {
        self.pins.iter().position(|pin| {
            pin.as_ref()
                .is_some_and(|ws| ws.find_window_column(window).is_some())
        })
    }

    pub(crate) fn pin_focus(&self, edge: usize) -> Option<WindowId> {
        self.pins[edge].as_ref()?.remembered_focus().map(|(_, w)| w)
    }

    fn return_pin(&mut self, edge: usize, replace: Option<usize>) {
        let Some(column) = self.pins[edge].take().and_then(|mut ws| ws.columns.pop()) else {
            return;
        };
        let strip = self.workspace_mut().unwrap();
        let index = replace.unwrap_or(if edge == 0 { 0 } else { strip.columns.len() });
        strip.columns.insert(index, column);
    }

    // Use the logical strip, not cached HWNDs (which may be clipped or parked).
    fn visible_strip_columns(
        &self,
        default_width: i32,
        gap: i32,
        view: i32,
    ) -> Option<(usize, usize)> {
        let ws = self.workspace()?;
        if ws.layout_mode != WorkspaceLayout::Scrolling {
            return None; // BStack and Spiral show all columns.
        }
        let mut left = -ws.scroll_offset.x;
        let mut full = None;
        let mut partial = None;
        for (i, column) in ws.columns.iter().enumerate() {
            let right = left + column.resolved_width(default_width);
            if left >= 0 && right <= view {
                full.get_or_insert((i, i)).1 = i;
            } else if right > 0 && left < view {
                partial.get_or_insert((i, i)).1 = i;
            }
            left = right + gap;
        }
        full.or(partial)
    }

    fn toggle_pin(&mut self, window: WindowId, edge: usize, visible: Option<(usize, usize)>) {
        if let Some(current) = self.pin_index(window) {
            if current == edge {
                let at = visible.map(|(first, last)| if edge == 0 { first } else { last + 1 });
                self.return_pin(edge, at);
            } else {
                self.pins.swap(current, edge);
            }
        } else {
            let strip = self.workspace_mut().unwrap();
            let Some(index) = strip.find_window_column(window) else {
                return;
            };
            let mut pin = Workspace::new();
            pin.columns.push(strip.columns.remove(index));
            self.return_pin(edge, Some(index));
            self.pins[edge] = Some(pin);
            let strip = self.workspace_mut().unwrap();
            strip.active_window = strip
                .columns
                .get(index)
                .or_else(|| strip.columns.last())
                .and_then(|column| column.active_tile());
        }
        self.set_focus(window);
    }

    pub(super) fn edit_stack(&mut self, window: WindowId, join_right: Option<bool>) -> bool {
        let Some(edge) = self.pin_index(window) else {
            return self.workspace_mut().unwrap().edit_stack(window, join_right);
        };
        // Only a pin command can join across the edge. Detach on the strip side.
        if join_right.is_some() {
            return false;
        }
        let pin = self.pins[edge].as_mut().unwrap();
        let Some(column) = pin.take_tile_into_new_column(0, window) else {
            return false;
        };
        pin.active_window = pin.columns[0].active_tile();
        let strip = self.workspace_mut().unwrap();
        let index = if edge == 0 { 0 } else { strip.columns.len() };
        strip.columns.insert(index, column);
        self.set_focus(window);
        true
    }

    /// The host owns free edges. A conflicting column travels with its old workspace.
    pub(super) fn migrate_pins_to(&mut self, host: &mut Monitor) -> bool {
        let mut inherited = false;
        for edge in 0..2 {
            if self.pins[edge]
                .as_ref()
                .map_or(true, |pin| pin.columns.is_empty())
            {
                continue;
            }
            if host.pins[edge]
                .as_ref()
                .map_or(true, |pin| pin.columns.is_empty())
            {
                host.pins[edge] = self.pins[edge].take();
                inherited = true;
            } else {
                self.return_pin(edge, None);
            }
        }
        if inherited && host.focus_window.is_none() {
            if let Some(id) = host.pin_focus(0).or_else(|| host.pin_focus(1)) {
                host.set_focus(id);
            }
        }
        inherited
    }
}

impl TilingEngine {
    pub fn is_pinned(&self, window: WindowId) -> bool {
        self.pin_location(window).is_some()
    }

    pub(super) fn pin_location(&self, window: WindowId) -> Option<(OutputId, usize)> {
        self.monitors
            .iter()
            .find_map(|(output, monitor)| monitor.pin_index(window).map(|edge| (*output, edge)))
    }

    pub fn toggle_pin(&mut self, right: bool, backend: &BackendHandle) {
        let Some(target) = self.resolve_action_target(backend) else {
            return;
        };
        let Some(output) = self.monitors.focused_id() else {
            return;
        };
        if target.floating || self.is_overview() {
            return;
        }
        let monitor = self.monitors.get(&output).unwrap();
        if let Some(index) = monitor
            .workspace()
            .unwrap()
            .find_window_column(target.window)
        {
            let column = &monitor.workspace().unwrap().columns[index];
            let windows: Vec<_> = column.tiles.iter().map(|t| t.window_id).collect();
            for window in windows {
                self.leave_sizing_states(window, false, backend);
            }
        }
        let edge = usize::from(right);
        let visible = if self.monitors.get(&output).unwrap().pin_index(target.window) == Some(edge)
        {
            self.refresh_strip_widths(output);
            let cfg = self.active_workspace_config(output).clone();
            let monitor = self.monitors.get_mut(&output).unwrap();
            if let Some(x) = self.animation.take_scroll_target(output) {
                monitor.workspace_mut().unwrap().scroll_offset.x = x;
            }
            let view = Self::view_width_for_monitor(monitor, &cfg);
            let width = Self::workspace_default_width(monitor.workspace().unwrap(), view, &cfg);
            monitor.visible_strip_columns(width, cfg.column_gap, view)
        } else {
            None
        };
        self.monitors
            .get_mut(&output)
            .unwrap()
            .toggle_pin(target.window, edge, visible);
        // Pin changes resize the strip, including columns whose width is
        // temporarily overridden by maximization. Reveal against the new widths.
        self.refresh_maximized_widths(output);
        if let Some((first, _)) = visible {
            // The old first visible slot anchors the expanded strip, including a
            // left insertion at that slot. Re-resolve proportional widths first.
            self.refresh_strip_widths(output);
            let cfg = self.active_workspace_config(output).clone();
            let monitor = self.monitors.get_mut(&output).unwrap();
            let view = Self::view_width_for_monitor(monitor, &cfg);
            let ws = monitor.workspace_mut().unwrap();
            let width = Self::workspace_default_width(ws, view, &cfg);
            ws.scroll_offset.x = ws.column_x_and_width(first, width, cfg.column_gap).0;
            ws.fit_scroll(width, cfg.column_gap, view);
        }
        self.maintain_empty_workspace(output);
        self.reveal_focused_column(output);
        self.apply_layout_for_monitor(output, backend);
    }

    /// Compute both edge slots against the original inset area. Gaps count
    /// toward each cap. Native minimum widths take precedence over the caps.
    pub(super) fn pin_layout(
        area: Rect,
        pins: &[Option<Workspace>; 2],
        cfg: &LayoutConfig,
    ) -> (Rect, [Option<Rect>; 2]) {
        let columns = pins.each_ref().map(|p| p.as_ref()?.columns.first());
        let count = columns.iter().flatten().count();
        if count == 0 {
            return (area, [None, None]);
        }
        let full = Self::tiling_rect_in(area, cfg);
        let limit = full.size.w / (count as u32 + 1);
        let gap = (cfg.column_gap.max(0) as u32).min(limit.saturating_sub(1));
        let mut strip = area;
        let slots = std::array::from_fn(|edge| {
            let column = columns[edge]?;
            let wanted = if column.maximized {
                limit
            } else if let Some(p) = column.width_proportion {
                proportion_px(full.size.w, cfg.column_gap, p).max(1) as u32
            } else {
                column.resolved_width(limit as i32).max(1) as u32
            };
            let width = wanted
                .min(limit.saturating_sub(gap))
                .max(column.min_width());
            let reserved = width
                .saturating_add(gap)
                .min(strip.size.w.saturating_sub(1));
            strip.size.w -= reserved;
            let x = if edge == 0 {
                strip.loc.x += reserved as i32;
                full.loc.x
            } else {
                full.right() - width as i32
            };
            Some(Rect::new(x, full.loc.y, width, full.size.h))
        });
        (strip, slots)
    }

    pub(crate) fn strip_work_area(monitor: &Monitor, cfg: &LayoutConfig) -> Rect {
        Self::pin_layout(monitor.work_area, &monitor.pins, cfg).0
    }

    pub(super) fn pin_positions(
        &self,
        monitor: &Monitor,
        cfg: &LayoutConfig,
    ) -> Vec<(WindowId, Rect)> {
        let (_, slots) = Self::pin_layout(monitor.work_area, &monitor.pins, cfg);
        let mut positions = Vec::new();
        for (pin, slot) in monitor.pins.iter().zip(slots) {
            if let (Some(pin), Some(slot)) = (pin, slot) {
                let mut strip = pin.clone();
                strip.columns[0].set_width(Some(slot.size.w));
                positions.extend(self.calculate_positions_at_zoom(
                    &strip,
                    slot,
                    0,
                    slot.size.h,
                    cfg,
                    1.0,
                ));
            }
        }
        positions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        let area = Rect::new(-1200, 10, 1200, 800);
        let mut monitor = Monitor::new(OutputId::from_name("left"), area, area);
        for i in 1..=3 {
            monitor.add_window_with_width(WindowId::new(i), Some(900));
        }
        monitor
    }

    #[test]
    fn swaps_edges_and_replaces_an_occupied_pin_without_losing_tiles() {
        let mut m = monitor();
        let [a, b, c] = [1, 2, 3].map(WindowId::new);
        m.toggle_pin(a, 0, None);
        m.toggle_pin(b, 1, None);
        m.toggle_pin(a, 1, None);
        assert_eq!(m.pin_index(b), Some(0));
        assert_eq!(m.pin_index(a), Some(1));
        m.toggle_pin(c, 1, None);
        assert_eq!(m.pin_index(c), Some(1));
        assert_eq!(m.workspace().unwrap().find_window_column(a), Some(0));
        m.toggle_pin(c, 1, None);
        m.toggle_pin(b, 0, None);
        assert_eq!(m.workspace().unwrap().columns.len(), 3);
        assert_eq!(m.focus_window, Some(b));
        assert_eq!(m.focus_column, Some(0));
    }

    #[test]
    fn stack_follows_monitor_and_unpins_on_current_workspace() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        assert!(m.workspace_mut().unwrap().edit_stack(a, Some(true)));
        m.toggle_pin(a, 0, None);
        m.switch_workspace(1);
        assert_eq!(m.pin_index(b), Some(0));
        assert_eq!(m.focus_window, Some(a));
        m.toggle_pin(a, 0, None);
        assert_eq!(m.workspace().unwrap().columns[0].tiles.len(), 2);
        assert_eq!(m.workspace().unwrap().columns[0].width, Some(900));
        assert!(m.workspaces[&0].find_window_column(b).is_none());
    }

    #[test]
    fn pinned_stack_rejects_joins_and_detaches_next_to_either_edge() {
        for edge in 0..2 {
            let mut m = monitor();
            let [a, b, c] = [1, 2, 3].map(WindowId::new);
            assert!(m.edit_stack(a, Some(true)));
            m.toggle_pin(a, edge, None);
            for right in [false, true] {
                assert!(!m.edit_stack(a, Some(right)));
                assert!(!m.edit_stack(c, Some(right)));
            }
            assert!(m.edit_stack(a, None));
            assert_eq!(m.pin_focus(edge), Some(b));
            assert!(!m.edit_stack(b, None));
            assert_eq!(m.workspace().unwrap().find_window_column(a), Some(edge));
            assert_eq!(m.workspace().unwrap().columns[edge].width, Some(900));
            assert_eq!(m.focus_window, Some(a));
        }
    }

    #[test]
    fn unplug_two_occupied_edges_release_each_pin_once() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        m.toggle_pin(a, 0, None);
        m.toggle_pin(b, 1, None);
        m.switch_workspace(1);
        let mut host = monitor();
        for edge in 0..2 {
            let id = WindowId::new(10 + edge as isize);
            host.add_window_with_width(id, Some(400));
            host.toggle_pin(id, edge, None);
        }
        m.migrate_pins_to(&mut host);
        m.migrate_pins_to(&mut host);
        assert!(m.pins.iter().all(Option::is_none));
        let ws = m.workspace().unwrap();
        assert_eq!(ws.columns.len(), 2);
        assert_eq!(ws.find_window_column(a), Some(0));
        assert_eq!(ws.find_window_column(b), Some(1));
        assert_eq!(m.workspaces[&0].columns.len(), 1);
    }

    #[test]
    fn unpin_prefers_fully_visible_columns_on_either_edge() {
        for edge in 0..2 {
            let mut m = monitor();
            for i in 4..=6 {
                m.add_window_with_width(WindowId::new(i), Some(900));
            }
            let pin = WindowId::new(6);
            m.toggle_pin(pin, edge, None);
            // 910..1810 and 1820..2720 are full; the adjacent columns peek in.
            m.workspace_mut().unwrap().scroll_offset.x = 850;
            let visible = m.visible_strip_columns(900, 10, 1950);
            assert_eq!(visible, Some((1, 2)));
            m.toggle_pin(pin, edge, visible);
            assert_eq!(m.focus_column, Some([1, 3][edge]));
            assert_eq!(
                m.workspace().unwrap().find_window_column(pin),
                m.focus_column
            );
        }
    }

    #[test]
    fn unpin_in_non_scrolling_layouts_keeps_the_outer_edge() {
        for mode in [WorkspaceLayout::BStack, WorkspaceLayout::Spiral] {
            let mut m = monitor();
            let pin = WindowId::new(4);
            m.add_window_with_width(pin, Some(600));
            m.toggle_pin(pin, 1, None);
            m.workspace_mut().unwrap().layout_mode = mode;
            let visible = m.visible_strip_columns(900, 0, 600);
            m.toggle_pin(pin, 1, visible);
            assert_eq!(m.focus_column, Some(3));
        }
    }

    #[test]
    fn unpin_uses_partial_columns_only_when_none_fit() {
        for edge in 0..2 {
            let mut m = monitor();
            m.add_window_with_width(WindowId::new(4), Some(900));
            let pin = WindowId::new(4);
            m.toggle_pin(pin, edge, None);
            m.workspace_mut().unwrap().scroll_offset.x = 1200;
            let visible = m.visible_strip_columns(900, 10, 400);
            assert_eq!(visible, Some((1, 1)));
            m.toggle_pin(pin, edge, visible);
            assert_eq!(m.focus_column, Some([1, 2][edge]));
        }
    }

    #[test]
    fn unplug_inherits_free_side_and_keeps_host_pin_on_conflict() {
        let mut gone = monitor();
        let [a, b, c] = [1, 2, 3].map(WindowId::new);
        assert!(gone.edit_stack(a, Some(true)));
        gone.toggle_pin(a, 0, None);
        gone.toggle_pin(c, 1, None);
        let area = Rect::new(0, 0, 1200, 800);
        let mut host = Monitor::new(OutputId::from_name("host"), area, area);
        let resident = WindowId::new(7);
        host.add_window_with_width(resident, Some(320));
        host.toggle_pin(resident, 1, None);
        gone.migrate_pins_to(&mut host);
        assert_eq!(host.pin_index(a), Some(0));
        assert_eq!(host.pin_index(b), Some(0));
        assert_eq!(host.pin_focus(0), Some(a));
        assert_eq!(host.pin_index(resident), Some(1));
        assert_eq!(host.focus_window, Some(resident));
        assert_eq!(gone.workspace().unwrap().find_window_column(c), Some(0));
        assert_eq!(gone.workspace().unwrap().columns.len(), 1);
        assert!(gone.pins.iter().all(Option::is_none));
    }

    #[test]
    fn unpin_empty_or_gap_only_view_falls_back_to_strip_ends() {
        for edge in 0..2 {
            let mut m = monitor();
            let pin = WindowId::new(3);
            m.toggle_pin(pin, edge, None);
            m.workspace_mut().unwrap().scroll_offset.x = 900;
            let gap_only = m.visible_strip_columns(900, 10, 10);
            assert_eq!(gap_only, None);
            m.toggle_pin(pin, edge, gap_only);
            assert_eq!(m.focus_column, Some(edge * 2));
        }
    }

    #[test]
    fn unplug_reuses_an_empty_pin_slot_after_its_window_closed() {
        let mut gone = monitor();
        let pin = WindowId::new(1);
        gone.toggle_pin(pin, 0, None);
        let area = Rect::new(0, 0, 1200, 800);
        let mut host = Monitor::new(OutputId::from_name("host"), area, area);
        let closed = WindowId::new(9);
        host.add_window_with_width(closed, Some(300));
        host.toggle_pin(closed, 0, None);
        host.remove_window(closed);
        gone.migrate_pins_to(&mut host);
        assert_eq!(host.pin_index(pin), Some(0));
        assert!(gone.workspace().unwrap().find_window_column(pin).is_none());
    }

    #[test]
    fn pinning_last_column_reveals_remaining_strip() {
        let mut m = monitor();
        let output = m.output_id;
        m.workspace_mut().unwrap().scroll_offset.x = 2000;
        m.toggle_pin(WindowId::new(3), 0, None);
        let mut engine = TilingEngine::new(LayoutConfig::default());
        engine.monitors.insert(output, m);
        engine.monitors.set_focused(output);
        engine.reveal_focused_column(output);
        let m = engine.monitors.get(&output).unwrap();
        assert_eq!(m.focus_window, Some(WindowId::new(3)));
        assert!(m.workspace().unwrap().scroll_offset.x < 1800);
    }

    #[test]
    fn unpin_right_stays_visible_after_maximized_neighbor_expands() {
        let mut cfg = LayoutConfig::default();
        cfg.column_gap = 0;
        cfg.outer_gaps = (0, 0, 0, 0);
        let mut engine = TilingEngine::new(cfg);
        engine.configure_motion(&crate::config::AnimationsConfig {
            enabled: false,
            ..Default::default()
        });
        let output = OutputId::from_name("one");
        let area = Rect::new(0, 0, 1200, 800);
        engine.register_monitor(output, area, area);
        let backend = BackendHandle::default_for_test();
        let pin = WindowId::new(2);
        let m = engine.monitors.get_mut(&output).unwrap();
        m.add_window_with_width(WindowId::new(1), Some(400));
        m.add_window_with_width(pin, Some(600));
        m.toggle_pin(pin, 1, None);
        m.workspace_mut().unwrap().columns[0].toggle_maximized(600);
        engine
            .tiled_windows
            .insert(pin, super::super::tests::make_window(pin.as_isize(), 0, 0));
        engine.toggle_pin(true, &backend);
        let ws = engine.monitors.get(&output).unwrap().workspace().unwrap();
        assert_eq!(ws.find_window_column(pin), Some(1));
        assert_eq!(ws.columns[0].width, Some(1200));
        assert_eq!(ws.scroll_offset.x, 600);
    }

    #[test]
    fn reconnect_last_display_keeps_focus_on_its_pin() {
        let mut m = monitor();
        let output = m.output_id;
        let pin = WindowId::new(3);
        m.toggle_pin(pin, 0, None);
        let area = m.bounds;
        let mut engine = TilingEngine::new(LayoutConfig::default());
        engine.monitors.insert(output, m);
        engine.monitors.set_focused(output);
        engine.unregister_monitor(&output);
        engine.register_monitor(output, area, area);
        let m = engine.monitors.get(&output).unwrap();
        assert_eq!(m.pin_index(pin), Some(0));
        assert_eq!(m.focus_window, Some(pin));
        assert_eq!(m.focus_column, None);
    }

    #[test]
    fn inheriting_a_pin_keeps_the_host_focused_column_in_view() {
        let mut cfg = LayoutConfig::default();
        cfg.column_gap = 0;
        cfg.outer_gaps = (0, 0, 0, 0);
        let mut engine = TilingEngine::new(cfg);
        engine.configure_motion(&crate::config::AnimationsConfig {
            enabled: false,
            ..Default::default()
        });
        let host = OutputId::from_name("host");
        let area = Rect::new(0, 0, 1200, 800);
        engine.register_monitor(host, area, area);
        let m = engine.monitors.get_mut(&host).unwrap();
        m.add_window_with_width(WindowId::new(7), Some(600));
        m.add_window_with_width(WindowId::new(8), Some(600));
        let mut gone = monitor();
        let output = gone.output_id;
        gone.toggle_pin(WindowId::new(3), 1, None);
        engine.monitors.insert(output, gone);
        engine.unregister_monitor(&output);
        let m = engine.monitors.get(&host).unwrap();
        assert_eq!(m.focus_window, Some(WindowId::new(8)));
        assert_eq!(m.workspace().unwrap().scroll_offset.x, 600);
    }

    #[test]
    fn unregister_inherits_both_free_edges_without_duplicate_tiles() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        let gone = m.output_id;
        m.toggle_pin(a, 0, None);
        m.toggle_pin(b, 1, None);
        let host = OutputId::from_name("remaining");
        let area = Rect::new(0, 0, 1200, 800);
        let mut engine = TilingEngine::new(LayoutConfig::default());
        engine.register_monitor(host, area, area);
        engine.monitors.insert(gone, m);
        engine.unregister_monitor(&gone);
        for (edge, id) in [a, b].into_iter().enumerate() {
            assert_eq!(engine.pin_location(id), Some((host, edge)));
            assert!(engine.locate_window(id).is_none());
        }
        engine.register_monitor(gone, area, area);
        for (edge, id) in [a, b].into_iter().enumerate() {
            assert_eq!(engine.pin_location(id), Some((host, edge)));
            assert!(engine.locate_window(id).is_none());
            assert_eq!(engine.monitors.get(&gone).unwrap().pin_index(id), None);
        }
    }

    #[test]
    fn pin_widths_include_gaps_and_respect_both_caps() {
        let mut m = monitor();
        let mut cfg = LayoutConfig::default();
        cfg.column_gap = 12;
        cfg.outer_gaps = (0, 0, 0, 0);
        let view = |m: &Monitor| TilingEngine::tiling_work_rect(m, &cfg);
        m.toggle_pin(WindowId::new(1), 0, None);
        assert_eq!(view(&m), Rect::new(-600, 10, 600, 800));
        m.toggle_pin(WindowId::new(2), 1, None);
        assert_eq!(view(&m), Rect::new(-800, 10, 400, 800));
        let engine = TilingEngine::new(cfg.clone());
        let pins = engine.pin_positions(&m, &cfg);
        assert_eq!(pins[0].1, Rect::new(-1200, 10, 388, 800));
        assert_eq!(pins[1].1, Rect::new(-388, 10, 388, 800));
        m.remove_window(WindowId::new(2));
        assert_eq!(view(&m).size.w, 600);
        m.remove_window(WindowId::new(1));
        assert_eq!(view(&m), m.work_area);
    }
}
