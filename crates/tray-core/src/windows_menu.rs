//! Keep TrackPopupMenu's focus, dismissal, keyboard navigation and nested
//! submenus. Paint its rows using the same surface and ink as the tools.
use super::{TrayAction, TrayMenu};
use crate::MenuItem;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE},
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU},
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        WindowsAndMessaging::*,
    },
};

struct Row {
    label: Vec<u16>,
    hint: Vec<u16>,
    enabled: bool,
    action: TrayAction,
    checked: bool,
    group_color: Option<u32>,
    width: i32,
}

struct Popup {
    rows: Vec<Row>,
    dpi: i32,
    font: HFONT,
    bg: HBRUSH,
    hover: HBRUSH,
    surfaces: [u32; 2],
    divider: HBRUSH,
    ink: u32,
    muted: u32,
    accent: u32,
}

thread_local! {
    static ACTIVE:RefCell<Option<Popup>>=const {RefCell::new(None)};
}

impl Drop for Popup {
    fn drop(&mut self) {
        unsafe {
            for obj in [self.font, self.bg, self.hover, self.divider] {
                DeleteObject(obj);
            }
        }
    }
}

impl Popup {
    unsafe fn new(point: POINT, dark: bool, [r, g, b]: [u8; 3]) -> Self {
        let mut dpi = 96;
        let mut y = 96;
        GetDpiForMonitor(
            MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST),
            MDT_EFFECTIVE_DPI,
            &mut dpi,
            &mut y,
        );
        let dpi = dpi as i32;
        let font = CreateFontW(
            -(13 * dpi + 48) / 96,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            windows_sys::w!("Microsoft YaHei UI"),
        );
        // COLORREF stores BGR.
        let surfaces = if dark {
            [0x242120, 0x554234]
        } else {
            [0xffffff, 0xfff5ea]
        };
        Self {
            rows: vec![],
            dpi,
            font,
            bg: CreateSolidBrush(surfaces[0]),
            hover: CreateSolidBrush(surfaces[1]),
            surfaces,
            divider: CreateSolidBrush(if dark { 0x514d4a } else { 0xedeae9 }),
            ink: if dark { 0xf3f1f0 } else { 0x231f1c },
            muted: if dark { 0xb7afac } else { 0x787471 },
            accent: u32::from_le_bytes([r, g, b, 0]),
        }
    }
    fn px(&self, points: i32) -> i32 {
        (points * self.dpi + 48) / 96
    }

    unsafe fn build(&mut self, items: &[MenuItem], dc: HDC) -> HMENU {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return menu;
        }
        SetMenuInfo(
            menu,
            &MENUINFO {
                cbSize: std::mem::size_of::<MENUINFO>() as u32,
                fMask: MIM_BACKGROUND,
                hbrBack: self.bg,
                ..Default::default()
            },
        );
        let text_width = |label: &[u16]| {
            let mut size = SIZE::default();
            GetTextExtentPoint32W(dc, label.as_ptr(), label.len() as i32, &mut size);
            size.cx
        };
        for entry in items {
            let submenu = if entry.children.is_empty() {
                null_mut()
            } else {
                let child = self.build(&entry.children, dc);
                if child.is_null() {
                    continue;
                }
                child
            };
            // Keep a native text label for screen readers and menu navigation.
            // Only the numeric ID survives in WM_DRAWITEM / WM_MEASUREITEM.
            let mut label: Vec<_> = entry.label.encode_utf16().chain([0]).collect();
            let key = self.rows.len() + 1;
            let info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_FTYPE | MIIM_STATE | MIIM_DATA | MIIM_ID | MIIM_STRING | MIIM_SUBMENU,
                fType: MFT_OWNERDRAW,
                fState: if entry.enabled {
                    MFS_ENABLED
                } else {
                    MFS_DISABLED
                },
                wID: key as u32,
                dwItemData: key,
                dwTypeData: label.as_mut_ptr(),
                cch: (label.len() - 1) as u32,
                hSubMenu: submenu,
                ..Default::default()
            };
            if InsertMenuItemW(menu, u32::MAX, 1, &info) == 0 {
                if !submenu.is_null() {
                    DestroyMenu(submenu);
                }
                continue;
            }
            label.pop();
            let hint: Vec<u16> = entry.hint.encode_utf16().collect();
            let width = (self.px(56) + text_width(&label) + text_width(&hint))
                .clamp(self.px(172), self.px(410));
            self.rows.push(Row {
                label,
                hint,
                action: entry.action,
                checked: entry.checked == Some(true),
                group_color: entry.group_color,
                enabled: entry.enabled,
                width,
            });
        }
        menu
    }

    unsafe fn draw(&self, row: &Row, item: &DRAWITEMSTRUCT) {
        let dc = item.hDC;
        let mut rect = item.rcItem;
        let highlighted = row.enabled && item.itemState & ODS_SELECTED != 0;
        FillRect(dc, &rect, if highlighted { self.hover } else { self.bg });
        let inset = self.px(10);
        if row.label.is_empty() {
            rect.left += inset;
            rect.right -= inset;
            rect.top = (rect.top + rect.bottom) / 2;
            rect.bottom = rect.top + 1;
            FillRect(dc, &rect, self.divider);
            return;
        }
        let saved = SaveDC(dc);
        SelectObject(dc, self.font);
        SetBkMode(dc, TRANSPARENT as i32);
        let flags = DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX;
        if let Some(color) = row.group_color {
            let [a, r, g, b] = color.to_be_bytes();
            let [br, bg, bb, _] = self.surfaces[usize::from(highlighted)].to_le_bytes();
            let blend = |channel: u8, behind: u8| {
                let alpha = u16::from(a);
                ((u16::from(channel) * alpha + u16::from(behind) * (255 - alpha) + 127) / 255) as u8
            };
            let x = rect.left + self.px(15);
            let y = (rect.top + rect.bottom) / 2;
            SelectObject(dc, GetStockObject(NULL_PEN));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(
                dc,
                u32::from_le_bytes([blend(r, br), blend(g, bg), blend(b, bb), 0]),
            );
            let dot = |diameter: i32| {
                let size = self.px(diameter);
                let left = x - size / 2;
                let top = y - size / 2;
                Ellipse(dc, left, top, left + size, top + size);
            };
            if row.checked {
                dot(16);
                SelectObject(dc, if highlighted { self.hover } else { self.bg });
                dot(13);
                SelectObject(dc, GetStockObject(DC_BRUSH));
                dot(6);
            } else {
                dot(10);
            }
        } else if row.checked {
            let mut check = rect;
            check.left += self.px(6);
            check.right = rect.left + self.px(24);
            SetTextColor(dc, self.accent);
            DrawTextW(dc, windows_sys::w!("✓"), 1, &mut check, flags | DT_CENTER);
        }
        rect.left += self.px(27);
        rect.right -= self.px(20);
        if !row.hint.is_empty() {
            let mut hint = rect;
            SetTextColor(dc, self.muted);
            DrawTextW(
                dc,
                row.hint.as_ptr(),
                row.hint.len() as i32,
                &mut hint,
                flags | DT_RIGHT,
            );
            let mut size = SIZE::default();
            GetTextExtentPoint32W(dc, row.hint.as_ptr(), row.hint.len() as i32, &mut size);
            rect.right -= size.cx + inset;
        }
        SetTextColor(
            dc,
            if !row.enabled {
                self.muted
            } else if highlighted {
                self.accent
            } else {
                self.ink
            },
        );
        DrawTextW(
            dc,
            row.label.as_ptr(),
            row.label.len() as i32,
            &mut rect,
            flags | DT_END_ELLIPSIS,
        );
        RestoreDC(dc, saved);
    }
}

pub(super) unsafe fn paint(message: u32, l_param: LPARAM) -> LRESULT {
    ACTIVE.with(|cell| {
        let active = cell.borrow();
        let Some(popup) = active.as_ref() else {
            return 0;
        };
        if message == WM_MEASUREITEM {
            let item = &mut *(l_param as *mut MEASUREITEMSTRUCT);
            if item.CtlType == ODT_MENU {
                if let Some(row) = popup.rows.get(item.itemData.wrapping_sub(1)) {
                    item.itemWidth = row.width as u32;
                    item.itemHeight = popup.px(if row.label.is_empty() { 9 } else { 28 }) as u32;
                    return 1;
                }
            }
        } else {
            let item = &*(l_param as *const DRAWITEMSTRUCT);
            if item.CtlType == ODT_MENU {
                if let Some(row) = popup.rows.get(item.itemData.wrapping_sub(1)) {
                    popup.draw(row, item);
                    return 1;
                }
            }
        }
        0
    })
}

pub(super) unsafe fn show(hwnd: HWND, model: TrayMenu) -> Option<TrayAction> {
    let mut point = POINT::default();
    if GetCursorPos(&mut point) == 0 || ACTIVE.with(|s| s.borrow().is_some()) {
        return None;
    }
    let mut popup = Popup::new(point, model.dark, model.accent);
    let dc = GetDC(null_mut());
    let old = SelectObject(dc, popup.font);
    let menu = popup.build(&model.items, dc);
    SelectObject(dc, old);
    ReleaseDC(null_mut(), dc);
    if menu.is_null() {
        return None;
    }
    ACTIVE.with(|s| s.replace(Some(popup)));
    SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NOANIMATION,
        point.x,
        point.y,
        0,
        hwnd,
        null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    let popup = ACTIVE.with(|s| s.take())?;
    popup
        .rows
        .get(id.checked_sub(1)? as usize)
        .map(|row| row.action)
}
