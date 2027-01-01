use super::{shortcuts::Shortcuts, InputError, Output, Stop};
use crate::keys::{ALT, CTRL, SHIFT, WIN};
use ritsukage_locale::tr;
use std::{ffi::c_void, ptr, sync::mpsc, time::Duration};

type Object = *const c_void;

#[repr(C)]
struct Point {
    x: f64,
    y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGEventSourceFlagsState(source: i32) -> u64;
    fn CGEventSourceKeyState(source: i32, key: u16) -> bool;
    fn CGEventTapCreate(
        location: u32,
        placement: u32,
        options: u32,
        mask: u64,
        callback: unsafe extern "C" fn(Object, u32, Object, *mut c_void) -> Object,
        info: *mut c_void,
    ) -> Object;
    fn CGEventTapEnable(tap: Object, enabled: bool);
    fn CGEventTapIsEnabled(tap: Object) -> bool;
    fn CGEventGetLocation(event: Object) -> Point;
    fn CGEventGetIntegerValueField(event: Object, field: u32) -> i64;
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: Object;
    fn CFMachPortCreateRunLoopSource(allocator: Object, port: Object, order: isize) -> Object;
    fn CFMachPortInvalidate(port: Object);
    fn CFRunLoopGetCurrent() -> Object;
    fn CFRunLoopAddSource(run_loop: Object, source: Object, mode: Object);
    fn CFRunLoopRemoveSource(run_loop: Object, source: Object, mode: Object);
    fn CFRunLoopRunInMode(mode: Object, seconds: f64, return_after_source: u8) -> i32;
    fn CFRelease(value: Object);
}

const LEFT: u32 = 1;
const RIGHT: u32 = 3;
const SCROLL: u32 = 22;
const OTHER: u32 = 25;
const MOUSE_ONLY: u64 = (1 << LEFT) | (1 << RIGHT) | (1 << SCROLL) | (1 << OTHER);

unsafe extern "C" fn mouse(_: Object, kind: u32, event: Object, context: *mut c_void) -> Object {
    let output = unsafe { &*context.cast::<Output>() };
    if !output.clicks() || event.is_null() {
        return event;
    }
    let code = match kind {
        LEFT => 1,
        RIGHT => 2,
        OTHER if unsafe { CGEventGetIntegerValueField(event, 3) } == 2 => 4,
        SCROLL => {
            let vertical = unsafe { CGEventGetIntegerValueField(event, 11) };
            let horizontal = unsafe { CGEventGetIntegerValueField(event, 12) };
            if vertical > 0 {
                8
            } else if vertical < 0 {
                16
            } else if horizontal > 0 {
                32
            } else if horizontal < 0 {
                64
            } else {
                return event;
            }
        }
        _ => return event,
    };
    let point = unsafe { CGEventGetLocation(event) };
    output.mouse(point.x as f32, point.y as f32, code);
    event
}

struct Mouse<'a> {
    tap: Object,
    source: Object,
    _output: &'a Output,
}

impl<'a> Mouse<'a> {
    fn start(output: &'a Output) -> Result<Self, InputError> {
        let unavailable = || InputError::Unavailable(tr!(input_click_feedback_failed).into());
        // Passive session tap on this thread's own run loop. The mask contains
        // mouse presses and wheel events only, no motion or keyboard events.
        unsafe {
            let tap = CGEventTapCreate(
                1,
                0,
                1,
                MOUSE_ONLY,
                mouse,
                ptr::from_ref(output).cast_mut().cast(),
            );
            if tap.is_null() {
                return Err(unavailable());
            }
            let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
            if source.is_null() {
                CFMachPortInvalidate(tap);
                CFRelease(tap);
                return Err(unavailable());
            }
            let mouse = Self {
                tap,
                source,
                _output: output,
            };
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
            CGEventTapEnable(tap, true);
            if !CGEventTapIsEnabled(tap) {
                return Err(unavailable());
            }
            Ok(mouse)
        }
    }
}

impl Drop for Mouse<'_> {
    fn drop(&mut self) {
        unsafe {
            CGEventTapEnable(self.tap, false);
            CFRunLoopRemoveSource(CFRunLoopGetCurrent(), self.source, kCFRunLoopDefaultMode);
            CFMachPortInvalidate(self.tap);
            CFRelease(self.source);
            CFRelease(self.tap);
        }
    }
}

pub(super) fn worker(output: Output, ready: mpsc::Sender<Result<Stop, InputError>>) {
    if !unsafe { CGPreflightListenEventAccess() } {
        let _ = ready.send(Err(InputError::Unavailable(
            tr!(macos_input_monitoring_permission_required).into(),
        )));
        return;
    }
    let mouse = if output.wants_clicks() {
        match Mouse::start(&output) {
            Ok(tap) => Some(tap),
            Err(error) => {
                let _ = ready.send(Err(error));
                return;
            }
        }
    } else {
        None
    };
    let (stop, rx) = mpsc::channel();
    if ready.send(Ok(Stop(stop))).is_err() {
        return;
    }
    let mut shortcuts = Shortcuts::default();
    let mut mouse_enabled = mouse.is_some();
    loop {
        let keys = output.keys();
        if keys && unsafe { IsSecureEventInputEnabled() } == 0 {
            let flags = unsafe { CGEventSourceFlagsState(0) };
            let mut modifiers = 0;
            for (bit, modifier) in [(17, SHIFT), (18, CTRL), (19, ALT), (20, WIN)] {
                if flags & (1 << bit) != 0 {
                    modifiers |= modifier;
                }
            }
            shortcuts.sample(
                modifiers,
                |_, key| unsafe { CGEventSourceKeyState(0, key) },
                |code| output.shortcut(code),
            );
        } else {
            shortcuts = Shortcuts::default();
        }
        let delay = Duration::from_millis(if keys { 12 } else { 24 });
        if let Some(mouse) = &mouse {
            let clicks = output.clicks();
            unsafe {
                if mouse_enabled != clicks {
                    CGEventTapEnable(mouse.tap, clicks);
                    mouse_enabled = clicks;
                }
                if clicks {
                    if !CGEventTapIsEnabled(mouse.tap)
                        || CFRunLoopRunInMode(kCFRunLoopDefaultMode, delay.as_secs_f64(), 0) == 1
                    {
                        break;
                    }
                    if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    continue;
                }
            }
        }
        if !matches!(rx.recv_timeout(delay), Err(mpsc::RecvTimeoutError::Timeout)) {
            break;
        }
    }
}
