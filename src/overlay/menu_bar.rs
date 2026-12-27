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
        UI::WindowsAndMessaging::*,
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
                    "dot" => 19 + text,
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

// Only the UI thread ever sees these. Do not hold a borrow across calls
// that can synchronously deliver another window message.
thread_local! {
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
    VIEW.replace(None);
}

pub(crate) unsafe fn update(owner: HWND, model: Option<MenuBar>) -> Result<()> {
    let Some(model) = model else {
        destroy();
        return Ok(());
    };
    let view = View::new(model);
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
        WM_LBUTTONUP | WM_RBUTTONUP => {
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
