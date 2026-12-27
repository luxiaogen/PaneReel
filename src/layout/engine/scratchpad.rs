//! Scratchpad members are ordinary floats with an extra parking state. The normal
//! hide/show ledger owns their visibility, including recovery on PaneReel exit.
use super::{BackendHandle, TilingEngine};
use crate::utils::{OutputId, Rect, WindowId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Parked,
    Shown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Member {
    pub state: State,
    pub rect: Rect,
}

impl Member {
    // One nonzero integer per axis on the 64-bit Windows targets. No pointers
    // or process-owned objects survive a restart.
    fn properties(self) -> [u64; 3] {
        let r = self.rect;
        [
            if self.state == State::Parked { 1 } else { 2 },
            ((r.loc.x as u64) << 32) | r.size.w as u64,
            ((r.loc.y as u64) << 32) | r.size.h as u64,
        ]
    }

    fn decode([tag, horizontal, vertical]: [u64; 3]) -> Option<Self> {
        let state = match tag {
            1 => State::Parked,
            2 => State::Shown,
            _ => return None,
        };
        let axis = |value: u64| {
            let start = (value >> 32) as i32;
            let size = value as u32;
            let length = i32::try_from(size).ok()?;
            start.checked_add(length)?;
            (length > 0).then_some((start, size))
        };
        let (x, w) = axis(horizontal)?;
        let (y, h) = axis(vertical)?;
        Some(Self {
            state,
            rect: Rect::new(x, y, w, h),
        })
    }
}

// HWND properties belong to this particular window, even across a PaneReel crash.
// Destroying it also drops the marker, including on reuse of the handle/PID.
#[cfg(windows)]
mod marker {
    use super::{Member, WindowId};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::UI::WindowsAndMessaging::{GetPropW, RemovePropW, SetPropW};

    // Keep the existing HWND property names so open windows survive a Drift upgrade.
    const KEYS: [PCWSTR; 3] = [
        w!("Drift.Scratchpad.v1"),
        w!("Drift.Scratchpad.X.v1"),
        w!("Drift.Scratchpad.Y.v1"),
    ];

    impl Member {
        pub(in crate::layout::engine) fn read(id: WindowId) -> Option<Self> {
            let hwnd = HWND(id.as_isize() as *mut _);
            let read = |key| unsafe { GetPropW(hwnd, key).0 as u64 };
            let tag = read(KEYS[0]);
            if tag == 0 {
                return None;
            }
            Self::decode([tag, read(KEYS[1]), read(KEYS[2])])
        }

        pub(super) fn write(self, id: WindowId) {
            let hwnd = HWND(id.as_isize() as *mut _);
            // Store the membership tag last. A denied write must not leave stale data.
            for (key, value) in KEYS.into_iter().zip(self.properties()).rev() {
                if let Err(err) = unsafe { SetPropW(hwnd, key, HANDLE(value as *mut _)) } {
                    Self::clear(id);
                    tracing::warn!("Scratchpad membership for {id:?} is session-only: {err}");
                    break;
                }
            }
        }

        pub(super) fn clear(id: WindowId) {
            let hwnd = HWND(id.as_isize() as *mut _);
            for key in KEYS {
                unsafe {
                    let _ = RemovePropW(hwnd, key);
                }
            }
        }
    }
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
    fn set_scratchpad_state(&mut self, id: WindowId, state: State) {
        self.scratchpad.insert(id, state);
        Member {
            state,
            rect: self.float_homes[&id].rect,
        }
        .write(id);
    }

    pub(super) fn remember_scratchpad(&self) {
        for (&id, &state) in &self.scratchpad {
            if let Some(home) = self.float_homes.get(&id) {
                Member {
                    state,
                    rect: home.rect,
                }
                .write(id);
            }
        }
    }

    pub(super) fn detach_scratchpad(&mut self, id: WindowId) -> bool {
        if self.scratchpad.remove(&id).is_none() {
            return false;
        }
        Member::clear(id);
        true
    }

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
        if self.detach_scratchpad(id) {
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
            self.set_scratchpad_state(id, State::Shown);
            self.focus_float(id, backend);
        } else {
            self.set_scratchpad_state(id, State::Parked);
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
            self.remember_scratchpad();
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
            self.place_float(id, rect, backend);
            self.set_scratchpad_state(id, State::Shown);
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
    fn restart_recovers_shown_and_parked_members_with_negative_origins() {
        let rect = Rect::new(-1910, -120, 840, 720);
        for state in [State::Parked, State::Shown] {
            let saved = Member { state, rect };
            assert_eq!(Member::decode(saved.properties()), Some(saved));
        }
    }

    #[test]
    fn restart_ignores_absent_unknown_or_incomplete_window_properties() {
        assert_eq!(Member::decode([0; 3]), None);
        assert_eq!(Member::decode([13, 400, 500]), None);
        assert_eq!(Member::decode([1, 0, 500]), None);
        assert_eq!(Member::decode([2, 400, u64::MAX]), None);
    }

    #[cfg(windows)]
    #[test]
    fn scratchpad_marker_survives_engine_restart_and_clears_on_detach() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP,
        };
        let create = || unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                24,
                32,
                240,
                160,
                None,
                None,
                None,
                None,
            )
            .unwrap()
        };
        let hwnd = create();
        let id = WindowId::new(hwnd.0 as isize);
        let rect = Rect::new(-820, 32, 240, 160);
        let mut first = TilingEngine::new(Default::default());
        first.register_float(id, OutputId::from_name("a"), 0, rect);
        first.set_scratchpad_state(id, State::Parked);
        drop(first);
        let mut second = TilingEngine::new(Default::default());
        let member = Member::read(id).unwrap();
        assert_eq!(
            member,
            Member {
                state: State::Parked,
                rect
            }
        );
        let area = Rect::new(0, 0, 1200, 800);
        // Quit put this HWND back at x=24, but its scratchpad lived on the left display.
        second.register_monitor(OutputId::from_name("b"), area, area);
        let left = Rect::new(-1200, 0, 1200, 800);
        second.register_monitor(OutputId::from_name("a"), left, left);
        let backend = BackendHandle::default_for_test();
        second.set_window_rules(vec![crate::config::WindowRule {
            open_fullscreen: Some(true),
            open_maximized_to_edges: Some(true),
            ..Default::default()
        }]);
        second.add_window_at_startup(crate::backend::WindowInfo::new(hwnd), &backend);
        assert!(second.parked(id));
        assert!(!second.is_fullscreen(id));
        assert!(second.is_floating(id));
        assert_eq!(second.float_homes[&id].output, OutputId::from_name("a"));
        assert_eq!(second.float_homes[&id].rect, rect);
        assert!(second.locate_window(id).is_none());
        second.set_scratchpad_state(id, State::Shown);
        assert_eq!(Member::read(id).unwrap().state, State::Shown);
        second.toggle_scratchpad_window(id, &backend);
        assert!(second.is_floating(id));
        assert!(Member::read(id).is_none());
        second.set_scratchpad_state(id, State::Parked);
        unsafe { DestroyWindow(hwnd).unwrap() };
        let other = create();
        assert!(Member::read(WindowId::new(other.0 as isize)).is_none());
        unsafe { DestroyWindow(other).unwrap() };
    }

    #[test]
    fn cascade_uses_monitor_origin_and_wraps_after_five() {
        let work = Rect::new(-1920, -100, 1920, 1000);
        assert_eq!(frame(work, 2), Rect::new(-1536, 100, 1152, 600));
        assert_eq!(frame(work, 0), frame(work, 5));
        assert_eq!(frame(work, 1).loc.x - frame(work, 0).loc.x, 32);
    }
}
