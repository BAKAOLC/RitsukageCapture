use egui::ViewportCommand;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{
            DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_CLOAK, DWMWA_COLOR_DEFAULT,
            DWMWA_TEXT_COLOR, DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_USE_IMMERSIVE_DARK_MODE,
        },
        Gdi::{InvalidateRect, RedrawWindow, RDW_FRAME, RDW_INVALIDATE, RDW_NOCHILDREN},
    },
    System::Threading::GetCurrentThreadId,
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

thread_local! {
    static VIEWPORT_CLASS: Cell<u32> = const { Cell::new(0) };
    static TRANSIENT: Cell<bool> = const { Cell::new(false) };
    static CREATED: Cell<HWND> = const { Cell::new(null_mut()) };
    static CAPTIONS: RefCell<Vec<(HWND, bool)>> = const { RefCell::new(Vec::new()) };
    static THEME_CHANGED: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
pub(super) struct ToolWindow {
    hwnd: HWND,
    hidden: bool,
    restore_focus: bool,
}

impl ToolWindow {
    pub(super) fn bind(&mut self) {
        let hwnd = CREATED.get();
        if !hwnd.is_null() {
            self.hwnd = hwnd;
            self.hidden = false;
        }
    }

    pub(super) fn hide_for_capture(&mut self, ctx: &egui::Context, id: egui::ViewportId) {
        if !self.hidden {
            if unsafe { IsWindowVisible(self.hwnd) } == 0 {
                return;
            }
            self.restore_focus = unsafe { GetForegroundWindow() } == self.hwnd;
            set_attribute(self.hwnd, DWMWA_CLOAK, true);
            unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.hidden = true;
        }
        // Keep the HWND and its native minimized/maximized state without
        // running a second pass over each panel on every selection frame.
        ctx.show_viewport_deferred(id, egui::ViewportBuilder::default(), |_, _| {});
    }

    pub(super) fn restore(&mut self, focus: bool) {
        if self.hidden {
            unsafe { ShowWindow(self.hwnd, SW_SHOWNA) };
            set_attribute(self.hwnd, DWMWA_CLOAK, false);
            self.hidden = false;
            if self.restore_focus && unsafe { IsIconic(self.hwnd) } == 0 {
                activate(self.hwnd);
            }
            return;
        }
        if focus && unsafe { IsWindowVisible(self.hwnd) } != 0 {
            activate(self.hwnd);
        }
    }

    // egui-winit skips repainting on WindowEvent::Moved. The last egui
    // viewport snapshot can still describe the old monitor and coordinates.
    pub(super) fn placement(&self, zoom: f32) -> Option<egui::Rect> {
        let mut outer = RECT::default();
        let mut inner = RECT::default();
        unsafe {
            if IsWindowVisible(self.hwnd) == 0
                || IsIconic(self.hwnd) != 0
                || IsZoomed(self.hwnd) != 0
                || GetWindowRect(self.hwnd, &mut outer) == 0
                || GetClientRect(self.hwnd, &mut inner) == 0
            {
                return None;
            }
            let scale = GetDpiForWindow(self.hwnd) as f32 * zoom / 96.;
            Some(egui::Rect::from_min_size(
                egui::pos2(outer.left as f32, outer.top as f32) / scale,
                egui::vec2(inner.right as f32, inner.bottom as f32) / scale,
            ))
        }
    }
}

fn activate(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        if GetForegroundWindow() != hwnd {
            SetForegroundWindow(hwnd);
        }
    }
}

pub(super) struct WindowShell {
    root: HWND,
    hook: HHOOK,
    theme: Option<egui::Theme>,
}

fn set_attribute(hwnd: HWND, attribute: i32, value: impl Into<u32>) -> bool {
    let value = value.into();
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attribute as u32,
            (&value as *const u32).cast(),
            std::mem::size_of_val(&value) as u32,
        ) >= 0
    }
}

fn high_contrast() -> bool {
    let mut contrast = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            contrast.cbSize,
            std::ptr::from_mut(&mut contrast).cast(),
            0,
        ) != 0
            && contrast.dwFlags.contains(HCF_HIGHCONTRASTON)
    }
}

fn colorref(color: egui::Color32) -> u32 {
    u32::from_le_bytes([color.r(), color.g(), color.b(), 0])
}

fn apply_caption(hwnd: HWND, ctx: &egui::Context, quick: bool, contrast: bool) -> bool {
    let (dark, background, text) = if contrast {
        (false, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_DEFAULT)
    } else {
        let theme = if quick {
            egui::Theme::Light
        } else {
            ctx.theme()
        };
        let style = ctx.style_of(theme);
        let visuals = &style.visuals;
        (
            visuals.dark_mode,
            colorref(visuals.panel_fill),
            colorref(visuals.widgets.noninteractive.fg_stroke.color),
        )
    };
    // DWM draws the caption buttons separately from the title text.
    let immersive = set_attribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, dark);
    set_attribute(hwnd, DWMWA_CAPTION_COLOR, background);
    set_attribute(hwnd, DWMWA_TEXT_COLOR, text);
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            RedrawWindow(
                hwnd,
                null(),
                null_mut(),
                RDW_FRAME | RDW_INVALIDATE | RDW_NOCHILDREN,
            );
        }
    }
    immersive
}

impl WindowShell {
    pub(super) fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let RawWindowHandle::Win32(window) = cc.window_handle().unwrap().as_raw() else {
            unreachable!()
        };
        let root = window.hwnd.get() as HWND;
        set_attribute(root, DWMWA_TRANSITIONS_FORCEDISABLED, true);
        // eframe exposes only the root HWND. winit may show a child viewport
        // from inside WM_CREATE, before its first egui callback.
        let hook = unsafe {
            VIEWPORT_CLASS.set(GetClassLongW(root, GCW_ATOM));
            SetWindowsHookExW(
                WH_CALLWNDPROC,
                Some(before_message),
                null_mut(),
                GetCurrentThreadId(),
            )
        };
        Self {
            root,
            hook,
            theme: None,
        }
    }

    pub(super) fn sync_theme(&mut self, ctx: &egui::Context) {
        let theme = ctx.theme();
        if self.theme == Some(theme) && !THEME_CHANGED.get() {
            return;
        }
        let contrast = high_contrast();
        let immersive = apply_caption(self.root, ctx, false, contrast);
        // Avoid egui-winit's synthetic WM_NCACTIVATE sequence. Keep the
        // backend fallback on Windows versions without immersive captions.
        ctx.options_mut(|options| options.sync_window_theme = !immersive && !contrast);
        // Do not hold a borrow across native calls that can dispatch messages.
        for (hwnd, quick) in CAPTIONS.with_borrow(Clone::clone) {
            apply_caption(hwnd, ctx, quick, contrast);
        }
        self.theme = Some(theme);
        THEME_CHANGED.set(false);
    }

    pub(super) fn cloak_dashboard(&self, hidden: bool) {
        // eframe shows the root after the first draw even for a tray launch.
        set_attribute(self.root, DWMWA_CLOAK, hidden);
    }

    pub(super) fn activate_dashboard(&self) {
        activate(self.root);
    }
}

impl Drop for WindowShell {
    fn drop(&mut self) {
        unsafe { UnhookWindowsHookEx(self.hook) };
        CAPTIONS.with_borrow_mut(Vec::clear);
    }
}

pub(super) fn show_viewport<T>(
    ctx: &egui::Context,
    id: egui::ViewportId,
    builder: egui::ViewportBuilder,
    mut draw: impl FnMut(&mut egui::Ui, egui::ViewportClass) -> T,
) -> T {
    let auto_show = builder.visible != Some(false);
    let decorated = builder.decorations != Some(false);
    TRANSIENT.set(builder.taskbar == Some(false));
    CREATED.set(null_mut());
    ctx.show_viewport_immediate(id, builder.with_visible(false), |ui, class| {
        let created = CREATED.get();
        let first = !created.is_null() || ui.ctx().cumulative_frame_nr() == 0;
        if decorated && !created.is_null() {
            let quick =
                id == egui::ViewportId::from_hash_of(("tool", crate::Tool::QuickRecording, false));
            CAPTIONS.with_borrow_mut(|windows| windows.push((created, quick)));
            apply_caption(created, ui.ctx(), quick, high_contrast());
        }
        let result = draw(ui, class);
        CREATED.set(null_mut());
        // Show after layout, placement and any explicit capture exclusions.
        if auto_show
            && first
            && !ui.ctx().viewport(|v| {
                v.commands
                    .iter()
                    .any(|cmd| matches!(cmd, ViewportCommand::Visible(_) | ViewportCommand::Close))
            })
        {
            ui.ctx().send_viewport_cmd(ViewportCommand::Visible(true));
        }
        result
    })
}

unsafe extern "system" fn before_message(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = &*(l as *const CWPSTRUCT);
        if msg.message == WM_NCDESTROY {
            CAPTIONS.with_borrow_mut(|windows| windows.retain(|&(hwnd, _)| hwnd != msg.hwnd));
        } else if matches!(
            msg.message,
            WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DWMCOMPOSITIONCHANGED
        ) && GetClassLongW(msg.hwnd, GCW_ATOM) == VIEWPORT_CLASS.get()
        {
            // winit reapplies the OS theme during WM_SETTINGCHANGE, even if
            // the app has a fixed preference. Update after it finishes.
            THEME_CHANGED.set(true);
            if IsWindowVisible(msg.hwnd) != 0 {
                InvalidateRect(msg.hwnd, null(), 0);
            }
        } else if msg.message == WM_CREATE
            && GetClassLongW(msg.hwnd, GCW_ATOM) == VIEWPORT_CLASS.get()
        {
            CREATED.set(msg.hwnd);
            set_attribute(msg.hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, true);
            if TRANSIENT.get() {
                SetWindowSubclass(msg.hwnd, Some(tool_window), 1, 0);
                let style = GetWindowLongW(msg.hwnd, GWL_EXSTYLE) as u32;
                SetWindowLongW(msg.hwnd, GWL_EXSTYLE, tool_style(style) as i32);
            }
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

fn tool_style(style: u32) -> u32 {
    (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW
}

// winit rewrites the extended style when showing, hiding or changing z-order.
unsafe extern "system" fn tool_window(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    if message == WM_STYLECHANGING && w as i32 == GWL_EXSTYLE {
        let style = &mut *(l as *mut STYLESTRUCT);
        style.styleNew = tool_style(style.styleNew);
    } else if message == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(tool_window), id);
    }
    DefSubclassProc(hwnd, message, w, l)
}
