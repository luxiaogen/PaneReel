//! Scratchpad members are ordinary floats with an extra parking state. The normal
//! hide/show ledger owns their visibility, including recovery on Drift exit.
use super::{BackendHandle, TilingEngine};
use crate::utils::{OutputId, Rect, WindowId};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Parked,
    Shown,
}

fn frame(work: Rect, cascade: usize) -> Rect {
    let step = 32 * (cascade % 5) as i32 - 64;
    let w = work.size.w * 3 / 5;
    let h = work.size.h * 3 / 5;
    Rect::new(
        work.loc.x + ((work.size.w - w) / 2) as i32 + step,
        work.loc.y + ((work.size.h - h) / 2) as i32 + step,
        w,
        h,
    )
}

impl TilingEngine {
    pub(super) fn parked(&self, id: WindowId) -> bool {
        self.scratchpad.get(&id) == Some(&State::Parked)
    }

    /// Shown members ride their monitor. A parked member moves only when
    /// pruning removed its old workspace. Never unminimize on a switch.
    pub(super) fn carry_scratchpad(&mut self, output: OutputId) {
        let Some(monitor) = self.monitors.get_mut(&output) else {
            return;
        };
        for (&id, state) in &self.scratchpad {
            let Some(home) = self.float_homes.get_mut(&id) else {
                continue;
            };
            if home.output != output
                || home.workspace == monitor.active_workspace
                || self.minimized.contains_key(&id)
            {
                continue;
            }
            if let Some(old) = monitor.workspaces.get_mut(&home.workspace) {
                if *state == State::Parked {
                    continue;
                }
                if old.active_float == Some(id) {
                    old.active_float = None;
                }
            }
            home.workspace = monitor.active_workspace;
        }
    }

    fn shown_here(&self, id: WindowId, output: OutputId, workspace: i32) -> bool {
        self.scratchpad.get(&id) == Some(&State::Shown)
            && self.float_location(id) == Some((output, workspace))
            && !self.is_minimized(id)
    }

    pub fn toggle_scratchpad_window(&mut self, id: WindowId, backend: &BackendHandle) {
        if self.is_overview() || self.parked(id) {
            return;
        }
        if self.scratchpad.remove(&id).is_some() {
            return; // Leave the selected window floating.
        }
        if self.is_pinned(id) || self.sticky_windows.contains(&id) || self.is_minimized(id) {
            return;
        }
        let tiled = !self.is_floating(id);
        self.set_window_floating(id, true, backend);
        let Some((output, workspace)) = self.float_location(id) else {
            return;
        };
        let shown = self
            .scratchpad
            .keys()
            .any(|&w| self.shown_here(w, output, workspace));
        if tiled {
            self.place_float(
                id,
                frame(
                    self.monitors.get(&output).unwrap().work_area,
                    self.scratchpad.len(),
                ),
                backend,
            );
        }
        if shown {
            self.scratchpad.insert(id, State::Shown);
            self.focus_float(id, backend);
        } else {
            self.scratchpad.insert(id, State::Parked);
            self.park_focus(output, backend);
        }
    }

    fn park_focus(&mut self, output: OutputId, backend: &BackendHandle) {
        let monitor = self.monitors.get_mut(&output).unwrap();
        let tile = monitor.focus_window;
        if let Some(ws) = monitor.workspace_mut() {
            ws.active_float = None;
        }
        self.apply_layout_for_monitor_with_activation(output, backend, false);
        if let Some(tile) = tile {
            self.focus_action_window(tile, backend);
        }
    }

    pub fn toggle_scratchpad(&mut self, focused: Option<WindowId>, backend: &BackendHandle) {
        if self.is_overview() {
            return;
        }
        let Some(m) = self.monitors.focused() else {
            return;
        };
        let (output, ws) = (m.output_id, m.active_workspace);
        if focused.is_some_and(|id| self.shown_here(id, output, ws))
            && self
                .scratchpad
                .keys()
                .all(|&id| self.is_minimized(id) || self.shown_here(id, output, ws))
        {
            for state in self.scratchpad.values_mut() {
                *state = State::Parked;
            }
            self.park_focus(output, backend);
        } else {
            self.show_scratchpad(None, backend);
        }
    }

    pub(super) fn show_scratchpad(&mut self, focus: Option<WindowId>, backend: &BackendHandle) {
        let Some(m) = self.monitors.focused() else {
            return;
        };
        let (output, ws, work) = (m.output_id, m.active_workspace, m.work_area);
        let mut members: Vec<_> = self
            .scratchpad
            .keys()
            .copied()
            .filter(|id| !self.is_minimized(*id) && self.float_homes.contains_key(id))
            .collect();
        members.sort_by_key(|id| (Some(*id) == focus, self.float_homes[id].seq));
        let Some(&last) = members.last() else { return };
        for id in members {
            let home = self.float_homes.get_mut(&id).unwrap();
            let source = home.output;
            let mut rect = home.rect;
            if let Some(m) = self.monitors.get_mut(&source) {
                if let Some(old) = m.workspaces.get_mut(&home.workspace) {
                    if old.active_float == Some(id) {
                        old.active_float = None;
                    }
                }
                if source != output {
                    rect =
                        crate::layout::floating_position::rescale_position(rect, m.work_area, work);
                }
            }
            home.output = output;
            home.workspace = ws;
            self.scratchpad.insert(id, State::Shown);
            self.place_float(id, rect, backend);
        }
        self.monitors
            .get_mut(&output)
            .unwrap()
            .workspace_mut()
            .unwrap()
            .active_float = Some(last);
        self.apply_layout_for_monitor_with_activation(output, backend, false);
        self.focus_float(last, backend);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cascade_uses_monitor_origin_and_wraps_after_five() {
        let work = Rect::new(-1920, -100, 1920, 1000);
        assert_eq!(frame(work, 2), Rect::new(-1536, 100, 1152, 600));
        assert_eq!(frame(work, 0), frame(work, 5));
        assert_eq!(frame(work, 1).loc.x - frame(work, 0).loc.x, 32);
    }
}
