use super::{contains_pixel, pos2, vec2, Duration, Hit, Instant, Rect};
use windows::Win32::{
    Foundation::HWND as WindowHandle,
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    },
    UI::Accessibility::{
        CUIAutomation8, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationTreeWalker,
        UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::ClientToScreen,
    UI::{
        HiDpi::{SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
        WindowsAndMessaging::{
            GetClientRect, GetParent, GetTopWindow, GetWindow, GetWindowRect,
            GetWindowThreadProcessId, IsIconic, IsWindowVisible, GW_HWNDNEXT,
        },
    },
};

pub(super) struct Locator {
    initialized: bool,
    automation: Option<Automation>,
}

struct Automation {
    client: IUIAutomation2,
    walker: IUIAutomationTreeWalker,
    cache: IUIAutomationCacheRequest,
}

impl Locator {
    pub(super) fn new() -> Self {
        // This dedicated worker exits with the selection. Keep its COM apartment and
        // physical pixel coordinates for the lifetime of the accessibility client.
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let automation = initialized.then(automation).and_then(Result::ok);
            Self {
                initialized,
                automation,
            }
        }
    }

    pub(super) fn controls_at(&self, hit: Hit, cancelled: impl Fn() -> bool) -> Vec<[i32; 4]> {
        let Some(mut rects) = native(hit) else {
            return Vec::new();
        };
        if let Some(automation) = &self.automation {
            let start = Instant::now();
            let expired = || start.elapsed() >= Duration::from_millis(80) || cancelled();
            if !expired() {
                accessible(automation, hit, &mut rects, expired);
            }
        }
        rects
    }
}

impl Drop for Locator {
    fn drop(&mut self) {
        self.automation.take();
        if self.initialized {
            unsafe { CoUninitialize() };
        }
    }
}

fn automation() -> windows::core::Result<Automation> {
    unsafe {
        let client: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
        client.SetAutoSetFocus(false)?;
        client.SetConnectionTimeout(50)?;
        client.SetTransactionTimeout(50)?;
        let walker = client.ControlViewWalker()?;
        // Fetch bounds and visibility in the same provider call as navigation.
        // Separate cross-process property reads often exhaust the hover budget.
        let cache = client.CreateCacheRequest()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
        cache.AddProperty(UIA_IsOffscreenPropertyId)?;
        Ok(Automation {
            client,
            walker,
            cache,
        })
    }
}

fn pixels(r: Rect) -> [i32; 4] {
    [
        r.min.x as i32,
        r.min.y as i32,
        r.width() as i32,
        r.height() as i32,
    ]
}

// The overlay covers the desktop. Descend from the pre-capture HWND, following
// only the frontmost visible child at each level without sending window messages.
pub(super) fn quick_hits(hit: Hit) -> Vec<[i32; 4]> {
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let rects = native(hit).unwrap_or_default();
        if !previous.is_null() {
            SetThreadDpiAwarenessContext(previous);
        }
        rects
    }
}

fn native(hit: Hit) -> Option<Vec<[i32; 4]>> {
    let mut parent = hit.handle as usize as HWND;
    let mut rects = Vec::new();
    let mut pid = 0;
    unsafe {
        if IsWindowVisible(parent) == 0
            || IsIconic(parent) != 0
            || GetWindowThreadProcessId(parent, &mut pid) == 0
            || pid != hit.pid
        {
            return None;
        }
    }
    let start = Instant::now();
    let mut clip = hit.area;
    let mut visited = 0;
    unsafe {
        for _ in 0..64 {
            let mut client = RECT::default();
            let mut origin = POINT::default();
            if GetClientRect(parent, &mut client) == 0 || ClientToScreen(parent, &mut origin) == 0 {
                break;
            }
            clip = clip.intersect(Rect::from_min_size(
                pos2(origin.x as f32, origin.y as f32),
                vec2(client.right as f32, client.bottom as f32),
            ));
            if !contains_pixel(clip, hit.point) {
                break;
            }
            let mut child = GetTopWindow(parent);
            while !child.is_null() {
                visited += 1;
                if visited > 4096 || start.elapsed() >= Duration::from_millis(8) {
                    return Some(rects);
                }
                let mut r = RECT::default();
                if GetParent(child) == parent
                    && IsWindowVisible(child) != 0
                    && GetWindowRect(child, &mut r) != 0
                {
                    let visible = clip.intersect(Rect::from_min_max(
                        pos2(r.left as f32, r.top as f32),
                        pos2(r.right as f32, r.bottom as f32),
                    ));
                    if contains_pixel(visible, hit.point) {
                        clip = visible;
                        rects.push(pixels(visible));
                        break;
                    }
                }
                child = GetWindow(child, GW_HWNDNEXT);
            }
            if child.is_null() {
                break;
            }
            parent = child;
        }
    }
    Some(rects)
}

fn accessible(
    automation: &Automation,
    hit: Hit,
    rects: &mut Vec<[i32; 4]>,
    expired: impl Fn() -> bool,
) {
    let Automation {
        client,
        walker,
        cache,
    } = automation;
    let mut clip = hit.area;
    let mut visited = 0;
    unsafe {
        let Ok(mut current) = client.ElementFromHandle(WindowHandle(hit.handle as usize as HWND))
        else {
            return;
        };
        for _ in 0..64 {
            if expired() || visited >= 512 {
                break;
            }
            let mut child = walker.GetFirstChildElementBuildCache(&current, cache);
            let mut best = None;
            let mut size = f32::INFINITY;
            while let Ok(element) = child {
                if visited >= 512 || expired() {
                    break;
                }
                visited += 1;
                if !element.CachedIsOffscreen().is_ok_and(|off| off.as_bool()) {
                    if let Ok(r) = element.CachedBoundingRectangle() {
                        let visible = clip.intersect(Rect::from_min_max(
                            pos2(r.left as f32, r.top as f32),
                            pos2(r.right as f32, r.bottom as f32),
                        ));
                        if contains_pixel(visible, hit.point) && visible.area() < size {
                            size = visible.area();
                            best = Some((element.clone(), visible));
                        }
                    }
                }
                if expired() {
                    break;
                }
                child = walker.GetNextSiblingElementBuildCache(&element, cache);
            }
            let Some((element, visible)) = best else {
                break;
            };
            current = element;
            clip = visible;
            rects.push(pixels(visible));
        }
    }
}
