//! A small, owned view of the strip. No HWND calls or display indices cross
//! the engine lock. Resolve clicks against live identities, not painted order.
use super::{BackendHandle, Rect, TilingEngine, WindowId, WorkspaceLayout};
use crate::config::MenuBarConfig;
use crate::input::WorkspaceRef;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Workspace(u64),
    Column(u64, WindowId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub target: Target,
    pub label: String,
    pub active: bool,
    pub empty: bool,
    pub local: bool,
    pub divider: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnMark {
    pub target: Target,
    pub visible: bool,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuBar {
    pub style: MenuBarConfig,
    pub bounds: Rect,
    pub work: Rect,
    pub dpi: i32,
    pub window_count: usize,
    pub items: Vec<Item>,
    pub columns: Vec<ColumnMark>,
}

fn label(style: &MenuBarConfig, name: Option<&str>, number: usize) -> String {
    let number = number.to_string();
    let name = name.filter(|s| !s.is_empty());
    let icon = name
        .and_then(|s| style.icons.get(s))
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("⊞");
    match style.workspace_style {
        "none" => String::new(),
        "icon" if name.is_some() => icon.into(),
        "icon_and_name" if name.is_some() && style.indicator == "circle" => icon.into(),
        "number" => number,
        _ if style.indicator == "circle" => number,
        "icon_and_name" if name.is_some() => format!("{icon} {}", name.unwrap()),
        _ => name.unwrap_or(&number).to_owned(),
    }
}

impl TilingEngine {
    pub fn menu_bar(&self) -> Option<MenuBar> {
        let current = self.monitors.focused()?;
        let style = self
            .full_config()
            .map(|c| c.menu_bar.clone())
            .unwrap_or_default();
        if !style.enabled
            || self.is_overview()
            || current.focus_window.is_some_and(|w| self.is_fullscreen(w))
        {
            return None;
        }
        let mut outputs: Vec<_> = self
            .monitors
            .values()
            .filter(|m| style.show == "all" || m.output_id == current.output_id)
            .collect();
        outputs.sort_by_key(|m| (m.bounds.loc.x, m.bounds.loc.y));
        let mut items = Vec::new();
        for m in outputs {
            let mut divider = !items.is_empty();
            for (idx, key) in m.workspace_ids().into_iter().enumerate() {
                let ws = &m.workspaces[&key];
                let active = m.active_workspace == key;
                if style.show == "active" && !active {
                    continue;
                }
                let empty = ws.columns.is_empty()
                    && !self.float_homes.iter().any(|(id, h)| {
                        !self.parked(*id) && h.output == m.output_id && h.workspace == key
                    })
                    && !self
                        .minimized
                        .values()
                        .any(|h| h.output == m.output_id && h.workspace == key);
                items.push(Item {
                    target: Target::Workspace(ws.ipc_id),
                    label: label(&style, ws.name.as_deref(), idx + 1),
                    active,
                    empty,
                    local: m.output_id == current.output_id,
                    divider,
                });
                divider = false;
            }
        }
        let mut columns = Vec::new();
        if style.columns {
            let ws = current.workspace()?;
            let cfg = self.active_workspace_config(current.output_id);
            let view = Self::view_width_for_monitor(current, cfg);
            let width = Self::workspace_default_width(ws, view, cfg);
            let mut x = -ws.scroll_offset.x;
            let mut add = |column: &crate::layout::Column, visible| {
                if let Some(tile) = column.active_tile() {
                    columns.push(ColumnMark {
                        target: Target::Column(ws.ipc_id, tile),
                        visible,
                        focused: current
                            .focus_window
                            .is_some_and(|w| column.index_of(w).is_some()),
                    });
                }
            };
            if let Some(pin) = &current.pins[0] {
                for column in &pin.columns {
                    add(column, true);
                }
            }
            for column in &ws.columns {
                let right = x + column.resolved_width(width);
                add(
                    column,
                    ws.layout_mode != WorkspaceLayout::Scrolling || (right > 0 && x < view),
                );
                x = right + cfg.column_gap;
            }
            if let Some(pin) = &current.pins[1] {
                for column in &pin.columns {
                    add(column, true);
                }
            }
        }
        Some(MenuBar {
            style,
            bounds: current.bounds,
            work: current.work_area,
            window_count: self.tiled_windows.len(),
            dpi: (current.scale_factor * 96.0).round() as i32,
            items,
            columns,
        })
    }

    pub fn select_menu_item(&mut self, target: Target, backend: &BackendHandle) {
        if self.is_overview() || self.full_config().is_some_and(|c| !c.menu_bar.enabled) {
            return;
        }
        let Some(current) = self.monitors.focused() else {
            return;
        };
        let Some(ws) = current.workspace() else {
            return;
        };
        match target {
            // Re-selecting the active item must not trigger keyboard back-and-forth.
            Target::Workspace(id) if id != ws.ipc_id => {
                let reference = WorkspaceRef::Id(id);
                if self
                    .resolve_workspace_reference(current.output_id, &reference)
                    .is_some()
                {
                    self.focus_workspace_ref(&reference, backend);
                }
            }
            Target::Column(id, window)
                if id == ws.ipc_id
                    && (ws.find_window_column(window).is_some()
                        || current.pin_index(window).is_some()) =>
            {
                self.focus_action_window(window, backend);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_bar_labels_use_numbers_icons_and_circle_fallbacks() {
        let mut c = MenuBarConfig::default();
        assert_eq!(label(&c, Some("写作"), 2), "写作");
        c.workspace_style = "icon";
        assert_eq!(label(&c, None, 2), "2");
        assert_eq!(label(&c, Some("dev"), 2), "⊞");
        c.icons.insert("dev".into(), "★".into());
        c.workspace_style = "icon_and_name";
        assert_eq!(label(&c, Some("dev"), 2), "★ dev");
        c.indicator = "circle";
        assert_eq!(label(&c, Some("dev"), 2), "★");
        c.workspace_style = "none";
        assert_eq!(label(&c, Some("dev"), 2), "");
    }
}
