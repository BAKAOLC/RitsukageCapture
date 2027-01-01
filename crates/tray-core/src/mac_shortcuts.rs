//! Carbon hot keys use the application's existing AppKit event loop.
//! Registration and removal both run on the main thread.
use super::{NativeBinding, ShortcutAction, Sink};
use ritsukage_locale::tr;
use std::{ffi::c_void, ptr::null_mut};

type Handle = *mut c_void;
#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}
#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}
const SIGNATURE: u32 = u32::from_be_bytes(*b"RGSH");

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetApplicationEventTarget() -> Handle;
    fn RegisterEventHotKey(
        key: u32,
        modifiers: u32,
        id: HotKeyId,
        target: Handle,
        options: u32,
        reference: *mut Handle,
    ) -> i32;
    fn UnregisterEventHotKey(reference: Handle) -> i32;
    fn InstallEventHandler(
        target: Handle,
        callback: unsafe extern "C" fn(Handle, Handle, Handle) -> i32,
        count: u32,
        types: *const EventType,
        context: Handle,
        handler: *mut Handle,
    ) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn GetEventParameter(
        event: Handle,
        name: u32,
        kind: u32,
        actual: *mut u32,
        size: u32,
        used: *mut u32,
        data: *mut HotKeyId,
    ) -> i32;
}

struct Context {
    actions: Vec<ShortcutAction>,
    sink: Sink,
}

pub(super) struct Registration {
    handles: Vec<Handle>,
    handler: Handle,
    _context: Box<Context>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            for &handle in &self.handles {
                UnregisterEventHotKey(handle);
            }
            RemoveEventHandler(self.handler);
        }
    }
}

unsafe extern "C" fn pressed(_: Handle, event: Handle, data: Handle) -> i32 {
    let mut id = HotKeyId {
        signature: 0,
        id: 0,
    };
    if GetEventParameter(
        event,
        u32::from_be_bytes(*b"----"),
        u32::from_be_bytes(*b"hkid"),
        null_mut(),
        std::mem::size_of::<HotKeyId>() as u32,
        null_mut(),
        &mut id,
    ) != 0
        || id.signature != SIGNATURE
    {
        return -9874; // eventNotHandledErr
    }
    // The context lives in a Box until RemoveEventHandler returns.
    let context = &*data.cast::<Context>();
    if let Some(action) = context.actions.get(id.id as usize) {
        context.sink.send(Ok(*action));
    }
    0
}

pub(super) fn register(bindings: Vec<NativeBinding>, sink: Sink) -> Result<Registration, String> {
    let mut context = Box::new(Context {
        actions: bindings.iter().map(|b| b.action).collect(),
        sink,
    });
    let mut handler = null_mut();
    let target = unsafe { GetApplicationEventTarget() };
    let ty = EventType {
        class: u32::from_be_bytes(*b"keyb"),
        kind: 6,
    };
    let code = unsafe {
        InstallEventHandler(
            target,
            pressed,
            1,
            &ty,
            (&mut *context as *mut Context).cast(),
            &mut handler,
        )
    };
    if code != 0 {
        return Err(tr!(carbon_shortcut_service_unavailable, code));
    }
    let mut handles = Vec::new();
    for (i, b) in bindings.into_iter().enumerate() {
        let Some(key) = code_for(b.gesture.key) else {
            context
                .sink
                .send(Err(tr!(macos_shortcut_key_unavailable, b.description)));
            continue;
        };
        let m = b.gesture.modifiers;
        let flags = ((m & 1) << 11) | ((m & 2) << 11) | ((m & 4) << 7) | ((m & 8) << 5);
        let id = HotKeyId {
            signature: SIGNATURE,
            id: i as u32,
        };
        let mut handle = null_mut();
        let code = unsafe { RegisterEventHotKey(key, flags, id, target, 0, &mut handle) };
        if code == 0 {
            handles.push(handle);
        } else {
            context.sink.send(Err(tr!(
                shortcut_in_use_or_unavailable_with_code,
                code,
                b.description
            )));
        }
    }
    Ok(Registration {
        handles,
        handler,
        _context: context,
    })
}

// ANSI virtual key positions, matching the original desktop app.
fn code_for(key: u32) -> Option<u32> {
    let alphabet = [
        0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16,
        6,
    ];
    let digits = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
    let functions = [
        122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90,
    ];
    Some(match key {
        0x41..=0x5a => alphabet[(key - 0x41) as usize],
        0x30..=0x39 => digits[(key - 0x30) as usize],
        0x70..=0x83 => functions[(key - 0x70) as usize],
        _ => return crate::keys::carbon(key),
    })
}
