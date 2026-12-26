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

    fn toggle_pin(&mut self, window: WindowId, edge: usize) {
        if let Some(current) = self.pin_index(window) {
            if current == edge {
                self.return_pin(edge, None);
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

    /// Hotplug migrates whole workspaces. Return pins before taking its snapshot.
    pub(super) fn release_pins(&mut self) {
        if self.pins.iter().all(Option::is_none) {
            return;
        }
        for edge in 0..2 {
            self.return_pin(edge, None);
        }
        if let Some(window) = self.focus_window {
            self.set_focus(window);
        }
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
        let monitor = self.monitors.get_mut(&output).unwrap();
        monitor.toggle_pin(target.window, usize::from(right));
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
        m.toggle_pin(a, 0);
        m.toggle_pin(b, 1);
        m.toggle_pin(a, 1);
        assert_eq!(m.pin_index(b), Some(0));
        assert_eq!(m.pin_index(a), Some(1));
        m.toggle_pin(c, 1);
        assert_eq!(m.pin_index(c), Some(1));
        assert_eq!(m.workspace().unwrap().find_window_column(a), Some(0));
        m.toggle_pin(c, 1);
        m.toggle_pin(b, 0);
        assert_eq!(m.workspace().unwrap().columns.len(), 3);
        assert_eq!(m.focus_window, Some(b));
        assert_eq!(m.focus_column, Some(0));
    }

    #[test]
    fn stack_follows_monitor_and_unpins_on_current_workspace() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        assert!(m.workspace_mut().unwrap().edit_stack(a, Some(true)));
        m.toggle_pin(a, 0);
        m.switch_workspace(1);
        assert_eq!(m.pin_index(b), Some(0));
        assert_eq!(m.focus_window, Some(a));
        m.toggle_pin(a, 0);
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
            m.toggle_pin(a, edge);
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
    fn disconnect_releases_both_pins_once_into_the_current_workspace() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        m.toggle_pin(a, 0);
        m.toggle_pin(b, 1);
        m.switch_workspace(1);
        m.release_pins();
        m.release_pins();
        assert!(m.pins.iter().all(Option::is_none));
        let ws = m.workspace().unwrap();
        assert_eq!(ws.columns.len(), 2);
        assert_eq!(ws.find_window_column(a), Some(0));
        assert_eq!(ws.find_window_column(b), Some(1));
        assert_eq!(m.workspaces[&0].columns.len(), 1);
    }

    #[test]
    fn pinning_last_column_reveals_remaining_strip() {
        let mut m = monitor();
        let output = m.output_id;
        m.workspace_mut().unwrap().scroll_offset.x = 2000;
        m.toggle_pin(WindowId::new(3), 0);
        let mut engine = TilingEngine::new(LayoutConfig::default());
        engine.monitors.insert(output, m);
        engine.monitors.set_focused(output);
        engine.reveal_focused_column(output);
        let m = engine.monitors.get(&output).unwrap();
        assert_eq!(m.focus_window, Some(WindowId::new(3)));
        assert!(m.workspace().unwrap().scroll_offset.x < 1800);
    }

    #[test]
    fn unregister_migrates_both_pins_as_normal_columns() {
        let mut m = monitor();
        let [a, b] = [1, 2].map(WindowId::new);
        let gone = m.output_id;
        m.toggle_pin(a, 0);
        m.toggle_pin(b, 1);
        let host = OutputId::from_name("remaining");
        let area = Rect::new(0, 0, 1200, 800);
        let mut engine = TilingEngine::new(LayoutConfig::default());
        engine.register_monitor(host, area, area);
        engine.monitors.insert(gone, m);
        engine.unregister_monitor(&gone);
        for id in [a, b] {
            assert!(!engine.is_pinned(id));
            assert_eq!(engine.locate_window(id).map(|loc| loc.0), Some(host));
        }
    }

    #[test]
    fn pin_widths_include_gaps_and_respect_both_caps() {
        let mut m = monitor();
        let mut cfg = LayoutConfig::default();
        cfg.column_gap = 12;
        cfg.outer_gaps = (0, 0, 0, 0);
        let view = |m: &Monitor| TilingEngine::tiling_work_rect(m, &cfg);
        m.toggle_pin(WindowId::new(1), 0);
        assert_eq!(view(&m), Rect::new(-600, 10, 600, 800));
        m.toggle_pin(WindowId::new(2), 1);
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
