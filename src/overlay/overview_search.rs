//! Session-local selection. A preview never changes the engine's real focus.
use crate::utils::WindowId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchItem {
    pub id: WindowId,
    pub pid: u32,
    pub title: String,
    pub app: String,
}

#[derive(Default)]
pub(super) struct Search {
    text: String,
    results: Vec<(WindowId, u32)>,
    index: Option<usize>,
}

impl Search {
    pub fn empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn query(&mut self, text: String, items: &[SearchItem], focus: Option<WindowId>) {
        if self.text != text {
            self.text = text;
            self.results.clear();
            self.refresh(items, focus);
        }
    }

    pub fn refresh(&mut self, items: &[SearchItem], focus: Option<WindowId>) {
        let previous = self
            .index
            .and_then(|index| self.results.get(index))
            .copied();
        self.results.clear();
        let text = self.text.to_lowercase();
        for item in items {
            if !text.is_empty() {
                let title = item.title.to_lowercase();
                let app = item.app.to_lowercase();
                if !text
                    .split_whitespace()
                    .all(|term| title.contains(term) || app.contains(term))
                {
                    continue;
                }
            }
            self.results.push((item.id, item.pid));
        }
        self.index = self
            .results
            .iter()
            .position(|&key| Some(key) == previous)
            .or_else(|| {
                if self.empty() {
                    self.results.iter().position(|entry| Some(entry.0) == focus)
                } else {
                    (!self.results.is_empty()).then_some(0)
                }
            });
    }

    pub fn follow_focus(&mut self, items: &[SearchItem], focus: Option<WindowId>) {
        if self.empty() {
            self.results.clear();
        }
        self.refresh(items, focus);
    }

    pub fn cycle(&mut self, reverse: bool) {
        let count = self.results.len();
        if count != 0 {
            self.index = Some(match (self.index, reverse) {
                (None, false) => 0,
                (None, true) => count - 1,
                (Some(i), false) => (i + 1) % count,
                (Some(i), true) => (i + count - 1) % count,
            });
        }
    }

    pub fn selected<'a>(&self, items: &'a [SearchItem]) -> Option<&'a SearchItem> {
        let key = *self.results.get(self.index?)?;
        items.iter().find(|item| (item.id, item.pid) == key)
    }

    pub fn matches(&self, id: WindowId) -> bool {
        self.empty() || self.results.iter().any(|entry| entry.0 == id)
    }

    pub fn caption(&self, items: &[SearchItem]) -> String {
        match self.selected(items) {
            Some(item) => format!(
                "{} / {}    {}    {}",
                self.index.unwrap() + 1,
                self.results.len(),
                item.app,
                item.title
            ),
            None if self.empty() => "Type a window title or app name".into(),
            None => "No matching windows".into(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Key {
    Cycle(bool),
    Select,
    Clear,
    Exit,
    Close,
    Navigate(u32),
}

pub(super) fn edit_key(
    vk: u32,
    ctrl: bool,
    shift: bool,
    composing: bool,
    empty: bool,
) -> Option<Key> {
    if composing {
        return None;
    }
    match (vk, ctrl, shift) {
        (0x09, false, _) => Some(Key::Cycle(shift)),
        (0x0d, false, false) => Some(Key::Select),
        (0x1b, false, false) => Some(if empty { Key::Exit } else { Key::Clear }),
        (0x57, true, false) => Some(Key::Close),
        (0x25..=0x28, false, false) if empty => Some(Key::Navigate(vk)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> [SearchItem; 3] {
        [
            (8, "Notes.exe", "总览 测试"),
            (3, "Code.exe", "总览.rs"),
            (2, "Code.exe", "Other"),
        ]
        .map(|(id, app, title)| SearchItem {
            id: WindowId::new(id),
            pid: 10,
            app: app.into(),
            title: title.into(),
        })
    }

    #[test]
    fn chinese_title_and_application_terms_can_mix_in_any_order() {
        let items = items();
        let mut search = Search::default();
        search.refresh(&items, Some(items[2].id));
        assert_eq!(search.selected(&items), Some(&items[2]));
        search.query("  coDE  总览 ".into(), &items, Some(items[2].id));
        assert_eq!(search.selected(&items), Some(&items[1]));
        assert!(search.matches(items[1].id));
        assert!(!search.matches(items[2].id));
        search.query("不存在".into(), &items, Some(items[2].id));
        search.cycle(false);
        assert!(search.selected(&items).is_none());
        search.query(String::new(), &items, Some(items[2].id));
        assert_eq!(search.selected(&items), Some(&items[2]));
    }

    #[test]
    fn tab_wraps_and_reconciles_a_closed_result_without_moving_real_focus() {
        let mut items = items();
        let mut search = Search::default();
        search.query("code".into(), &items, None);
        search.cycle(true);
        assert_eq!(search.selected(&items), Some(&items[2]));
        search.cycle(false);
        assert_eq!(search.selected(&items), Some(&items[1]));
        items[1].pid += 1;
        assert!(search.selected(&items).is_none());
        search.refresh(&items[2..], None);
        assert_eq!(search.selected(&items), Some(&items[2]));
        search.refresh(&[], None);
        assert!(search.selected(&items).is_none());
    }

    #[test]
    fn empty_workspace_never_defaults_to_a_close_target_in_another_workspace() {
        let items = items();
        let mut search = Search::default();
        search.refresh(&items, None);
        assert!(search.selected(&items).is_none());
        search.cycle(true);
        assert_eq!(search.selected(&items), Some(&items[2]));
        search.follow_focus(&items, Some(items[0].id));
        assert!(search.caption(&items).contains("总览 测试"));
    }

    #[test]
    fn ime_owns_navigation_and_escape_during_composition() {
        for vk in [0x09, 0x0d, 0x1b, 0x25, 0x57] {
            assert_eq!(edit_key(vk, vk == 0x57, false, true, false), None);
        }
        assert_eq!(edit_key(0x1b, false, false, false, false), Some(Key::Clear));
        assert_eq!(edit_key(0x1b, false, false, false, true), Some(Key::Exit));
        assert_eq!(edit_key(0x57, true, false, false, false), Some(Key::Close));
        assert_eq!(edit_key(0x57, false, false, false, false), None);
        assert_eq!(edit_key(0x25, false, false, false, false), None);
        assert_eq!(
            edit_key(0x09, false, true, false, false),
            Some(Key::Cycle(true))
        );
    }
}
