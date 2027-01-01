use super::*;
use std::{
    ffi::{c_char, c_void, CStr},
    os::unix::ffi::OsStrExt,
};

type Object = usize;

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Object;
    fn sel_registerName(name: *const c_char) -> Object;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> Object;
    fn objc_autoreleasePoolPop(pool: Object);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: *const c_void);
    fn CFRetain(value: *const c_void) -> *const c_void;
    fn CFDataCreate(allocator: Object, bytes: *const u8, len: isize) -> Object;
    fn CFEqual(a: Object, b: Object) -> u8;
    fn CFStringCreateWithCString(allocator: Object, bytes: *const c_char, encoding: u32) -> Object;
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: Object,
        bytes: *const u8,
        len: isize,
        directory: u8,
    ) -> Object;
    fn CFURLGetString(url: Object) -> Object;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> Object;
    fn AXUIElementSetMessagingTimeout(element: Object, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Object, attribute: Object, value: *mut Object)
        -> i32;
    fn AXUIElementGetPid(element: Object, pid: *mut i32) -> i32;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventCreateKeyboardEvent(source: Object, key: u16, down: bool) -> Object;
    fn CGEventSetFlags(event: Object, flags: u64);
    fn CGEventPostToPid(pid: i32, event: Object);
}

struct Retained(Object);
impl Drop for Retained {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CFRelease(self.0 as *const c_void) }
        }
    }
}

impl Retained {
    fn string(name: &CStr) -> Self {
        Self(unsafe { CFStringCreateWithCString(0, name.as_ptr(), 0x08000100) })
    }
    fn attribute(&self, name: &CStr) -> Option<Self> {
        let key = Self::string(name);
        let mut value = 0;
        if key.0 == 0 || self.0 == 0 {
            return None;
        }
        unsafe {
            if AXUIElementSetMessagingTimeout(self.0, 0.25) != 0
                || AXUIElementCopyAttributeValue(self.0, key.0, &mut value) != 0
            {
                return None;
            }
        }
        (value != 0).then_some(Self(value))
    }
}

fn pasteboard<R>(read: impl FnOnce(Object) -> R) -> R {
    // A delayed paste can be checked on a worker thread without an AppKit pool.
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send: unsafe extern "C" fn(Object, Object) -> Object =
            std::mem::transmute(objc_msgSend as *const ());
        let board = send(
            objc_getClass(c"NSPasteboard".as_ptr()),
            sel_registerName(c"generalPasteboard".as_ptr()),
        );
        let result = read(board);
        objc_autoreleasePoolPop(pool);
        result
    }
}

fn change_count() -> Object {
    pasteboard(|board| unsafe {
        let send: unsafe extern "C" fn(Object, Object) -> Object =
            std::mem::transmute(objc_msgSend as *const ());
        send(board, sel_registerName(c"changeCount".as_ptr()))
    })
}

pub fn append_files(paths: &[&Path]) -> Result<(), String> {
    if paths.len() > 1 {
        // File URLs must be distinct NSPasteboard items. Keep the preview or
        // path text on the first item while replacing the list of file URLs.
        return pasteboard(|board| unsafe {
            let read: unsafe extern "C" fn(Object, Object, Object) -> Object =
                std::mem::transmute(objc_msgSend as *const ());
            let set: unsafe extern "C" fn(Object, Object, Object, Object) -> i8 =
                std::mem::transmute(objc_msgSend as *const ());
            for name in [c"public.tiff", c"public.utf8-plain-text"] {
                let ty = Retained::string(name);
                let data = read(board, sel_registerName(c"dataForType:".as_ptr()), ty.0);
                if data != 0 {
                    let data = Retained(CFRetain(data as *const c_void) as Object);
                    clipboard_with(|clip| clip.set().file_list(paths))?;
                    if set(
                        board,
                        sel_registerName(c"setData:forType:".as_ptr()),
                        data.0,
                        ty.0,
                    ) != 0
                    {
                        return Ok(());
                    }
                    break;
                }
            }
            Err(tr!(could_not_copy_files).into())
        });
    }
    let bytes = paths[0].as_os_str().as_bytes();
    let url = Retained(unsafe {
        CFURLCreateFromFileSystemRepresentation(0, bytes.as_ptr(), bytes.len() as isize, 0)
    });
    let kind = Retained::string(c"public.file-url");
    if url.0 != 0
        && kind.0 != 0
        && pasteboard(|board| unsafe {
            // Add a file URL to the item that already holds image or text data.
            let set: unsafe extern "C" fn(Object, Object, Object, Object) -> i8 =
                std::mem::transmute(objc_msgSend as *const ());
            set(
                board,
                sel_registerName(c"setString:forType:".as_ptr()),
                CFURLGetString(url.0),
                kind.0,
            ) != 0
        })
    {
        Ok(())
    } else {
        Err(tr!(could_not_copy_file).into())
    }
}

pub fn append_png(png: &[u8]) -> Result<(), String> {
    let data = Retained(unsafe { CFDataCreate(0, png.as_ptr(), png.len() as isize) });
    let kind = Retained::string(c"public.png");
    if data.0 != 0
        && kind.0 != 0
        && pasteboard(|board| unsafe {
            let set: unsafe extern "C" fn(Object, Object, Object, Object) -> i8 =
                std::mem::transmute(objc_msgSend as *const ());
            set(
                board,
                sel_registerName(c"setData:forType:".as_ptr()),
                data.0,
                kind.0,
            ) != 0
        })
    {
        Ok(())
    } else {
        Err(tr!(could_not_copy_hdr_image).into())
    }
}

pub struct Focus {
    app: Retained,
    input: Retained,
    pid: i32,
}

pub fn focus() -> Option<Arc<Focus>> {
    if !unsafe { AXIsProcessTrusted() && CGPreflightPostEventAccess() } {
        return None;
    }
    let system = Retained(unsafe { AXUIElementCreateSystemWide() });
    let app = system.attribute(c"AXFocusedApplication")?;
    let mut pid = 0;
    if unsafe { AXUIElementGetPid(app.0, &mut pid) } != 0
        || pid <= 0
        || pid as u32 == std::process::id()
    {
        return None;
    }
    let input = app.attribute(c"AXFocusedUIElement")?;
    Some(Arc::new(Focus { app, input, pid }))
}

pub fn paste(ctx: &Context) {
    let target = ctx
        .data_mut(|d| {
            d.remove_temp::<Option<Arc<Focus>>>(egui::Id::unique("screenshot-paste-focus"))
        })
        .flatten();
    let Some(target) = target else {
        return;
    };
    let count = change_count();
    std::thread::spawn(move || {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(15));
            if change_count() != count {
                return;
            }
            if unsafe { CGEventSourceFlagsState(0) } & 0x1e0000 != 0 {
                continue;
            }
            let Some(active) = focus() else {
                continue;
            };
            if active.pid != target.pid
                || unsafe {
                    CFEqual(target.app.0, active.app.0) == 0
                        || CFEqual(target.input.0, active.input.0) == 0
                }
            {
                return;
            }
            let events = [(55, true), (9, true), (9, false), (55, false)]
                .map(|(key, down)| Retained(unsafe { CGEventCreateKeyboardEvent(0, key, down) }));
            if events.iter().any(|e| e.0 == 0)
                || change_count() != count
                || unsafe { CGEventSourceFlagsState(0) } & 0x1e0000 != 0
            {
                return;
            }
            for (index, event) in events.iter().enumerate() {
                unsafe {
                    CGEventSetFlags(event.0, if index == 3 { 0 } else { 0x100000 });
                    CGEventPostToPid(target.pid, event.0);
                }
            }
            break;
        }
    });
}
