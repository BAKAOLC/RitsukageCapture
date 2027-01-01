// The two flat layers only cover pixels outside the selection. Using a window
// region keeps the hole transparent even without compositor capture exclusion.
use super::*;
use egui::Rect;
use std::cell::Cell;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Gdi::{
        CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, SetWindowRgn, RGN_DIFF,
        RGN_ERROR,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        WindowsAndMessaging::*,
    },
};

fn find(title: &str) -> Option<HWND> {
    let wide: Vec<_> = title.encode_utf16().chain([0]).collect();
    unsafe {
        let window = FindWindowW(null(), wide.as_ptr());
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        (pid == std::process::id()).then_some(window)
    }
}

pub(super) fn work_area(display: Rect) -> Rect {
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    };
    let point = POINT {
        x: display.center().x as i32,
        y: display.center().y as i32,
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return display;
        }
    }
    let r = info.rcWork;
    Rect::from_min_max(
        egui::pos2(r.left as f32, r.top as f32),
        egui::pos2(r.right as f32, r.bottom as f32),
    )
}

pub(super) fn exclude(title: &str) -> bool {
    find(title)
        .is_some_and(|hwnd| unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 })
}

pub(super) fn prepare_preview(title: &str) -> bool {
    find(title).is_some_and(|hwnd| unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            (style | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW) as i32,
        );
        SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
    })
}

struct Handles {
    ctx: egui::Context,
    region: Cell<Rect>,
    drag: Cell<Option<layout::Resize>>,
    pending: Cell<Option<Rect>>,
}

// Only the thin border accepts input, and only before the first capture.
// The boxed state is owned by Layer and is detached before DestroyWindow.
unsafe extern "system" fn border_proc(hwnd: HWND, message: u32, w: usize, l: isize) -> isize {
    use windows_sys::Win32::Foundation::POINT;
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Handles;
    if let Some(edge) = state.as_ref() {
        match message {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as isize,
            WM_CAPTURECHANGED => edge.drag.set(None),
            WM_SETCURSOR | WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
                let mut p = POINT::default();
                if GetCursorPos(&mut p) == 0 {
                    return DefWindowProcW(hwnd, message, w, l);
                }
                let pointer = egui::pos2(p.x as f32, p.y as f32);
                if message == WM_SETCURSOR {
                    let handle = edge
                        .drag
                        .get()
                        .unwrap_or_else(|| layout::Resize::begin(edge.region.get(), pointer));
                    let cursor = match (handle.x, handle.y) {
                        (0, _) => IDC_SIZENS,
                        (_, 0) => IDC_SIZEWE,
                        (x, y) if x == y => IDC_SIZENWSE,
                        _ => IDC_SIZENESW,
                    };
                    SetCursor(LoadCursorW(null_mut(), cursor));
                    return 1;
                }
                if message == WM_LBUTTONDOWN {
                    edge.drag
                        .set(Some(layout::Resize::begin(edge.region.get(), pointer)));
                    SetCapture(hwnd);
                } else if let Some(drag) = edge.drag.get() {
                    edge.pending.set(Some(drag.update(pointer)));
                    edge.ctx.request_repaint();
                    if message == WM_LBUTTONUP {
                        edge.drag.set(None);
                        ReleaseCapture();
                    }
                }
                return 0;
            }
            _ => {}
        }
    }
    DefWindowProcW(hwnd, message, w, l)
}

struct Layer {
    hwnd: isize,
    class: Vec<u16>,
    handles: Option<Box<Handles>>,
}
impl Drop for Layer {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.hwnd as HWND, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd as HWND);
            UnregisterClassW(self.class.as_ptr(), GetModuleHandleW(null()));
        }
    }
}

impl Layer {
    fn new(name: &str, argb: u32) -> Option<Self> {
        let [alpha, red, green, blue] = argb.to_be_bytes();
        if alpha == 0 {
            return None;
        }
        let class: Vec<_> = name.encode_utf16().chain([0]).collect();
        unsafe {
            let module = GetModuleHandleW(null());
            let brush = CreateSolidBrush(u32::from_le_bytes([red, green, blue, 0]));
            if brush.is_null() {
                return None;
            }
            let descriptor = WNDCLASSW {
                lpfnWndProc: Some(border_proc),
                hInstance: module,
                hbrBackground: brush,
                lpszClassName: class.as_ptr(),
                ..Default::default()
            };
            if RegisterClassW(&descriptor) == 0 {
                DeleteObject(brush);
                return None;
            }
            // The system owns the class brush after RegisterClassW succeeds.
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST,
                class.as_ptr(),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                module,
                null(),
            );
            if hwnd.is_null() {
                UnregisterClassW(class.as_ptr(), module);
                return None;
            }
            let layer = Self {
                hwnd: hwnd as isize,
                class,
                handles: None,
            };
            if SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA) == 0 {
                return None;
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            Some(layer)
        }
    }

    fn resize(&mut self, ctx: &egui::Context, region: Rect, enabled: bool) -> Option<Rect> {
        let hwnd = self.hwnd as HWND;
        if enabled != self.handles.is_some() {
            unsafe {
                let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                if enabled {
                    let handles = Box::new(Handles {
                        ctx: ctx.clone(),
                        region: Cell::new(region),
                        drag: Cell::new(None),
                        pending: Cell::new(None),
                    });
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&*handles as *const Handles) as isize);
                    self.handles = Some(handles);
                    SetWindowLongW(hwnd, GWL_EXSTYLE, (style & !WS_EX_TRANSPARENT) as i32);
                } else {
                    SetWindowLongW(hwnd, GWL_EXSTYLE, (style | WS_EX_TRANSPARENT) as i32);
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if self
                        .handles
                        .as_ref()
                        .is_some_and(|h| h.drag.get().is_some())
                    {
                        ReleaseCapture();
                    }
                    self.handles = None;
                }
            }
        }
        let handles = self.handles.as_ref()?;
        handles.region.set(region);
        handles.pending.take()
    }

    fn position(&self, outside: Rect, inside: Rect, panel: HWND) {
        let w = outside.width() as i32;
        let h = outside.height() as i32;
        let hole = inside.translate(-outside.min.to_vec2());
        let hwnd = self.hwnd as HWND;
        unsafe {
            let shape = CreateRectRgn(0, 0, w, h);
            let opening = CreateRectRgn(
                hole.left() as i32,
                hole.top() as i32,
                hole.right() as i32,
                hole.bottom() as i32,
            );
            let clipped = !shape.is_null()
                && !opening.is_null()
                && CombineRgn(shape, shape, opening, RGN_DIFF) != RGN_ERROR;
            DeleteObject(opening);
            if !clipped || SetWindowRgn(hwnd, shape, 1) == 0 {
                DeleteObject(shape);
                ShowWindow(hwnd, SW_HIDE);
                return;
            }
            SetWindowPos(
                hwnd,
                panel,
                outside.left() as i32,
                outside.top() as i32,
                w,
                h,
                SWP_SHOWWINDOW | SWP_NOACTIVATE,
            );
        }
    }
}

#[derive(Default)]
pub(super) struct Mask {
    region: Option<Rect>,
    shade: Option<Layer>,
    edge: Option<Layer>,
}

impl Mask {
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        region: Rect,
        screens: &[Rect],
        resize: bool,
    ) -> Option<Rect> {
        if screens.is_empty() {
            return None;
        }
        if self.region == Some(region) {
            return self.edge.as_mut()?.resize(ctx, region, resize);
        }
        let panel = find(&panel_title())?;
        if self.region.is_none() {
            let style = crate::selection::appearance(ctx);
            self.shade = Layer::new("RitsukageCapture.Scroll.Shade", style.mask);
            self.edge = Layer::new(
                "RitsukageCapture.Scroll.Edge",
                style.border.unwrap_or(style.accent),
            );
        }
        self.region = Some(region);
        let desktop = screens.iter().copied().fold(Rect::NOTHING, Rect::union);
        let border = region.expand(3.);
        if let Some(shade) = self.shade.as_ref() {
            shade.position(desktop, border, panel);
        }
        if let Some(edge) = self.edge.as_mut() {
            edge.position(border, region, panel);
            return edge.resize(ctx, region, resize);
        }
        None
    }
}
