//! Non-activating companion to the tray. All HWND operations run on the
//! existing tray pump. The engine supplies an immutable model on changes only.
use super::guide_paint::{blend, Surface};
use crate::{
    hooks::TrayIcon,
    layout::engine::menu_bar::{MenuBar, Target},
    utils::Rect,
};
use std::cell::{Cell, RefCell};
use windows::{
    core::{w, Result},
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
};

const BASE: u32 = 0x101e31;
const ICE: u32 = 0x91e1ff;

struct View {
    bar: MenuBar,
    area: Rect,
    slots: Vec<(i32, i32, Target)>,
}

fn px(dpi: i32, n: i32) -> i32 {
    (dpi * n + 48) / 96
}

impl View {
    fn new(bar: MenuBar) -> Self {
        let s = |n| px(bar.dpi, n);
        let mut widths: Vec<_> = bar
            .items
            .iter()
            .map(|item| {
                let text: i32 = item
                    .label
                    .chars()
                    .take(20)
                    .map(|c| if c.is_ascii() { 8 } else { 14 })
                    .sum();
                let w = match bar.style.indicator {
                    "circle" => 24,
                    "dot" if text == 0 => 18,
                    "dot" => 25 + text,
                    _ => 14 + text,
                };
                s(w.clamp(18, 124))
            })
            .collect();
        if bar.style.equal_width && matches!(bar.style.indicator, "box" | "pill") {
            let max = widths.iter().copied().max().unwrap_or_default();
            widths.fill(max);
        }
        let count = bar.columns.len() as i32;
        let map = (count * s(12)).min(s(bar.style.columns_width as i32));
        let limit = (bar.work.size.w as i32 * 2 / 3 - map - s(30)) / (widths.len() as i32).max(1);
        let mut x = s(8);
        let mut slots = Vec::new();
        for (item, width) in bar.items.iter().zip(widths) {
            if item.divider {
                x += s(8);
            }
            let right = x + width.min(limit.max(s(12)));
            slots.push((x, right, item.target));
            x = right + s(3);
        }
        if count > 0 {
            x += s(8);
            for (i, column) in bar.columns.iter().enumerate() {
                let i = i as i32;
                slots.push((
                    x + i * map / count,
                    x + (i + 1) * map / count,
                    column.target,
                ));
            }
            x += map + s(3);
        }
        let w = x + s(5);
        let h = s(32);
        // Prefer the taskbar band outside the work area. Never reserve a
        // strut or resize a tile. Auto-hide and vertical taskbars have no band.
        let screen = bar.bounds;
        let work = bar.work;
        let bottom = screen.bottom() - work.bottom();
        let top = work.loc.y - screen.loc.y;
        let y = if bottom >= h {
            work.bottom() + (bottom - h) / 2
        } else if top >= h {
            screen.loc.y + (top - h) / 2
        } else {
            work.bottom() - h - s(4)
        };
        let x = (work.right() - s(268) - w).max(work.loc.x + (work.size.w as i32 - w) / 2);
        Self {
            bar,
            area: Rect::new(x, y, w as u32, h as u32),
            slots,
        }
    }

    fn avoid_buttons(&mut self, blocked: &[(i32, i32)]) {
        let pad = px(self.bar.dpi, 6);
        // Centred taskbar groups can grow half a button on each side
        // while Explorer is still animating the new foreground app.
        let guard = px(self.bar.dpi, 24);
        let w = self.area.size.w as i32;
        let work = self.bar.work;
        let mut start = work.loc.x + pad;
        let mut best = None;
        for &(left, right) in blocked
            .iter()
            .chain(std::iter::once(&(work.right(), work.right())))
        {
            let end = if left == work.right() {
                left - pad
            } else {
                left - guard
            };
            if end - start >= w {
                let x = self.area.loc.x.clamp(start, end - w);
                let distance = self.area.loc.x.abs_diff(x);
                best = Some(best.map_or((distance, x), |old| std::cmp::min(old, (distance, x))));
            }
            start = start.max(right + guard);
        }
        if let Some((_, x)) = best {
            self.area.loc.x = x;
        } else {
            // A crowded taskbar has no safe slot. Stay draggable above it.
            self.area.loc.y = work.bottom() - self.area.size.h as i32 - pad;
        }
    }

    fn clamp_x(&self, x: i32) -> i32 {
        let left = self.bar.work.loc.x;
        let right = (self.bar.work.right() - self.area.size.w as i32).max(left);
        x.clamp(left, right)
    }

    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        let margin = px(self.bar.dpi, 4);
        if y < margin || y >= self.area.size.h as i32 - margin {
            return None;
        }
        self.slots
            .iter()
            .find(|&&(l, r, _)| (l..r).contains(&x))
            .map(|s| s.2)
    }

    unsafe fn paint(&self, dc: HDC) {
        let s = |n| px(self.bar.dpi, n);
        let (w, h) = (self.area.size.w as i32, self.area.size.h as i32);
        let Some(mut surface) = Surface::new(w, h, BASE) else {
            return;
        };
        let font = CreateFontW(
            -s(14),
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as _,
            OUT_DEFAULT_PRECIS.0 as _,
            CLIP_DEFAULT_PRECIS.0 as _,
            CLEARTYPE_QUALITY.0 as _,
            DEFAULT_PITCH.0 as _,
            w!("Segoe UI"),
        );
        let old = SelectObject(surface.dc(), font);
        let style = &self.bar.style;
        for (item, &(l, r, _)) in self.bar.items.iter().zip(&self.slots) {
            if item.divider {
                surface.rect(l - s(6), s(7), l - s(5), h - s(7), 0x46596a);
            }
            let tint = |c| if item.local { c } else { blend(BASE, c, 0.60) };
            let dot = style.indicator == "dot";
            let outline =
                !item.active && (style.inactive_style == "outlined" || (dot && item.empty));
            let fill = tint(if item.active {
                ICE
            } else if item.empty {
                0x223249
            } else {
                0x385a77
            });
            let stroke = tint(if item.empty { 0x52677f } else { 0x80b2db });
            let (left, top, right, bottom) = if dot {
                let cx = if item.label.is_empty() {
                    (l + r) / 2
                } else {
                    l + s(7)
                };
                let size = s(if item.active { 5 } else { 4 });
                (cx - size, h / 2 - size, cx + size, h / 2 + size)
            } else {
                (l, s(4), r, h - s(4))
            };
            let radius = if style.indicator == "box" {
                s(4)
            } else {
                (bottom - top) / 2
            };
            surface.round_rect(
                left as _,
                top as _,
                right as _,
                bottom as _,
                radius as _,
                if outline { BASE } else { fill },
                outline.then_some((stroke, s(1) as _)),
            );
            let ink = if item.active && !dot {
                BASE
            } else if item.active {
                ICE
            } else if item.empty {
                0x91a2b6
            } else {
                0xf2f8ff
            };
            surface.text(
                font,
                &item.label,
                RECT {
                    left: if dot { l + s(14) } else { l },
                    right: r,
                    top: 0,
                    bottom: h,
                },
                tint(ink),
                DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_END_ELLIPSIS,
            );
        }
        for (column, &(l, r, _)) in self
            .bar
            .columns
            .iter()
            .zip(&self.slots[self.bar.items.len()..])
        {
            let inset = if r - l > s(5) { s(1) } else { 0 };
            let color = if column.focused {
                ICE
            } else if column.visible {
                0x527ca2
            } else {
                0x35465d
            };
            surface.round_rect(
                (l + inset) as _,
                s(7) as _,
                (r - inset) as _,
                (h - s(7)) as _,
                s(2) as _,
                color,
                column.visible.then_some((ICE, s(1) as _)),
            );
        }
        surface.blit(dc, 0, 0);
        SelectObject(surface.dc(), old);
        let _ = DeleteObject(font);
    }
}

// Query only the shell's taskbar controls, never other applications. Explorer
// may be busy, so keep COM off the engine, tray and input threads.
type ButtonSpans = Vec<(i32, i32)>;
static BUTTONS: parking_lot::Mutex<Option<(Rect, ButtonSpans)>> = parking_lot::Mutex::new(None);

pub(crate) fn refresh_taskbar(bounds: Rect) {
    use std::sync::{mpsc, OnceLock};
    static REQUESTS: OnceLock<mpsc::Sender<Rect>> = OnceLock::new();
    let tx = REQUESTS.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || unsafe {
            use windows::Win32::System::Com::{
                CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED,
            };
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            while let Ok(bounds) = rx.recv() {
                // Collapse a burst of window creations into one lookup.
                std::thread::sleep(std::time::Duration::from_millis(180));
                let bounds = rx.try_iter().last().unwrap_or(bounds);
                if let Ok(spans) = taskbar_controls(bounds) {
                    *BUTTONS.lock() = Some((bounds, spans));
                }
                // Explorer can raise the taskbar without moving its buttons.
                // Reassert the non-activating picker once after the shell settles.
                crate::hooks::tray::redraw_bar();
            }
            CoUninitialize();
        });
        tx
    });
    let _ = tx.send(bounds);
}

unsafe fn taskbar_controls(bounds: Rect) -> Result<ButtonSpans> {
    use windows::Win32::{
        System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
        UI::Accessibility::*,
    };
    let automation: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
    let mut spans = Vec::new();
    for name in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut last = HWND::default();
        while let Ok(hwnd) = FindWindowExW(None, last, name, None) {
            last = hwnd;
            let mut band = RECT::default();
            GetWindowRect(hwnd, &mut band)?;
            if band.left >= bounds.right()
                || band.right <= bounds.loc.x
                || band.top >= bounds.bottom()
                || band.bottom <= bounds.loc.y
            {
                continue;
            }
            let controls = automation
                .ElementFromHandle(hwnd)?
                .FindAll(TreeScope_Descendants, &automation.CreateTrueCondition()?)?;
            for i in 0..controls.Length()? {
                let Ok(element) = controls.GetElement(i) else {
                    continue;
                };
                let Ok(kind) = element.CurrentControlType() else {
                    continue;
                };
                if ![
                    UIA_ButtonControlTypeId,
                    UIA_ListItemControlTypeId,
                    UIA_MenuItemControlTypeId,
                    UIA_CheckBoxControlTypeId,
                    UIA_EditControlTypeId,
                    UIA_SplitButtonControlTypeId,
                ]
                .contains(&kind)
                {
                    continue;
                }
                let Ok(r) = element.CurrentBoundingRectangle() else {
                    continue;
                };
                if r.right > r.left
                    && r.top < band.bottom
                    && r.bottom > band.top
                    && r.right > bounds.loc.x
                    && r.left < bounds.right()
                {
                    spans.push((r.left, r.right));
                }
            }
        }
    }
    spans.sort_unstable();
    Ok(spans)
}

// Only the UI thread ever sees these. Do not hold a borrow across calls
// that can synchronously deliver another window message.
thread_local! {
    // A user can slide the picker out of the way on a busy or auto-hidden
    // taskbar. Keep the local offset only for this monitor and session.
    static POSITION: Cell<Option<(Rect,i32)>> = const { Cell::new(None) };
    static PRESS: Cell<Option<(i32,bool)>> = const { Cell::new(None) };
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

pub(crate) fn destroy() {
    let hwnd = WINDOW.replace(HWND::default());
    if !hwnd.is_invalid() {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
    PRESS.set(None);
    VIEW.replace(None);
}

pub(crate) unsafe fn update(owner: HWND, model: Option<MenuBar>) -> Result<()> {
    let Some(model) = model else {
        destroy();
        return Ok(());
    };
    let mut view = View::new(model);
    if let Some((bounds, x)) = POSITION.get() {
        if bounds == view.bar.bounds {
            view.area.loc.x = view.clamp_x(x);
        }
    }
    if view.area.loc.y >= view.bar.work.bottom() || view.area.bottom() <= view.bar.work.loc.y {
        let cache = BUTTONS.lock();
        if let Some((bounds, buttons)) = &*cache {
            if *bounds == view.bar.bounds {
                view.avoid_buttons(buttons);
            }
        }
    }
    let area = view.area;
    let mut hwnd = WINDOW.get();
    if hwnd.is_invalid() {
        let name = w!("PaneReelMenuBar");
        let instance = GetModuleHandleW(None)?;
        RegisterClassW(&WNDCLASSW {
            hInstance: instance.into(),
            lpszClassName: name,
            lpfnWndProc: Some(wnd_proc),
            hCursor: LoadCursorW(None, IDC_HAND)?,
            ..Default::default()
        });
        hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            name,
            w!("PaneReel Workspaces"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            owner,
            None,
            instance,
            None,
        )?;
        WINDOW.set(hwnd);
        crate::window::block_out::apply_to(
            crate::window::block_out::Overlay::MenuBar,
            hwnd.0 as isize,
        );
    }
    VIEW.replace(Some(view));
    let (w, h) = (area.size.w as i32, area.size.h as i32);
    let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, h, h);
    if SetWindowRgn(hwnd, region, false) == 0 {
        let _ = DeleteObject(region);
    }
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        area.loc.x,
        area.loc.y,
        w,
        h,
        SWP_NOACTIVATE | SWP_SHOWWINDOW,
    )?;
    let _ = InvalidateRect(hwnd, None, false);
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as _),
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            VIEW.with_borrow(|v| {
                if let Some(view) = v {
                    view.paint(dc)
                }
            });
            let _ = EndPaint(hwnd, &ps);
        }
        WM_LBUTTONDOWN => {
            PRESS.set(Some((lp.0 as i16 as i32, false)));
            SetCapture(hwnd);
        }
        WM_CAPTURECHANGED => PRESS.set(None),
        WM_MOUSEMOVE if PRESS.get().is_some() => {
            let delta = lp.0 as i16 as i32;
            let pos = VIEW.with_borrow_mut(|view| {
                let view = view.as_mut()?;
                let (grab, dragged) = PRESS.get()?;
                if !dragged && (delta - grab).abs() < px(view.bar.dpi, 5) {
                    return None;
                }
                PRESS.set(Some((grab, true)));
                let x = view.clamp_x(view.area.loc.x + delta - grab);
                POSITION.set(Some((view.bar.bounds, x)));
                view.area.loc.x = x;
                Some((x, view.area.loc.y))
            });
            if let Some((x, y)) = pos {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                );
            }
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            if msg == WM_LBUTTONUP {
                let press = PRESS.take();
                let _ = ReleaseCapture();
                if !matches!(press, Some((_, false))) {
                    return LRESULT(0);
                }
            }
            let target = VIEW.with_borrow(|v| {
                v.as_ref()?
                    .hit(lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32)
            });
            if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
                TrayIcon::bar_click(owner, if msg == WM_RBUTTONUP { None } else { target });
            }
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::MenuBarConfig,
        layout::engine::menu_bar::{ColumnMark, Item},
        utils::WindowId,
    };

    #[test]
    fn menu_bar_hit_regions_match_each_scaled_workspace_and_column() {
        for dpi in [96, 120, 144, 192] {
            for shape in MenuBarConfig::INDICATORS {
                let mut style = MenuBarConfig::default();
                style.indicator = shape;
                style.columns = true;
                let mut view = View::new(MenuBar {
                    style,
                    dpi,
                    window_count: 1,
                    bounds: Rect::new(-1920, 0, 1920, 1080),
                    work: Rect::new(-1920, 0, 1920, 1000),
                    items: (1..=3)
                        .map(|id| Item {
                            target: Target::Workspace(id),
                            label: format!("Dev {id}"),
                            active: id == 2,
                            empty: id == 3,
                            local: true,
                            divider: false,
                        })
                        .collect(),
                    columns: vec![ColumnMark {
                        target: Target::Column(2, WindowId::new(12)),
                        visible: true,
                        focused: true,
                    }],
                });
                assert!(view.area.loc.y >= view.bar.work.bottom());
                assert!(view.area.bottom() <= view.bar.bounds.bottom());
                assert_eq!(view.slots.len(), 4);
                let mid = view.area.size.h as i32 / 2;
                assert_eq!(view.hit(2, mid), None);
                for &(l, r, target) in &view.slots {
                    assert_eq!(view.hit((l + r) / 2, mid), Some(target));
                    assert_eq!(view.hit(l, 0), None);
                }
                assert_eq!(view.clamp_x(100), -(view.area.size.w as i32));
                assert_eq!(view.clamp_x(-3000), -1920);
                view.avoid_buttons(&[(-1920, -1820), (-1070, 0)]);
                assert!(view.area.loc.x > -1820 && view.area.right() < -1070);
                view.avoid_buttons(&[(-1920, 0)]);
                assert!(view.area.bottom() < view.bar.work.bottom());
            }
        }
    }
}
