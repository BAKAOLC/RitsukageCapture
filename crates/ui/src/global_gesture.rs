use super::*;
use crate::actions::{enabled, saved_kind, text, Kind};
use ritsukage_settings_core::GlobalMouseSettings;
use std::sync::{Arc, Mutex};

pub(crate) const CTRL: u8 = 1;
pub(crate) const SHIFT: u8 = 2;
pub(crate) const ALT: u8 = 4;
pub(crate) const META: u8 = 8;
pub(crate) const BUTTONS: [&str; 5] = ["LeftDrag", "RightDrag", "MiddleDrag", "X1Drag", "X2Drag"];

pub(crate) fn split(text: &str) -> Option<(u8, &str)> {
    let mut flags = 0;
    let mut parts = text.split('+').map(str::trim).peekable();
    while let Some(word) = parts.next() {
        if parts.peek().is_none() {
            return (!word.is_empty()).then_some((flags, word));
        }
        let bit = match word.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => CTRL,
            "alt" => ALT,
            "shift" => SHIFT,
            "meta" | "win" | "cmd" | "super" => META,
            _ => return None,
        };
        if flags & bit != 0 {
            return None;
        }
        flags |= bit;
    }
    None
}
pub(crate) fn format_gesture(bits: u8, button: &str) -> String {
    let mut text = String::new();
    for (bit, key) in [
        (CTRL, "Ctrl+"),
        (SHIFT, "Shift+"),
        (ALT, "Alt+"),
        (META, "Meta+"),
    ] {
        if bits & bit != 0 {
            text.push_str(key);
        }
    }
    text.push_str(button);
    text
}

pub(crate) fn parse(text: &str) -> Option<(u8, u8)> {
    let (flags, name) = split(text)?;
    let index = BUTTONS
        .iter()
        .position(|button| name.eq_ignore_ascii_case(button))?;
    (flags != 0).then_some((flags, 1 << index))
}
pub(crate) fn supported() -> bool {
    cfg!(any(windows, target_os = "macos", target_os = "linux"))
        && !ritsukage_desktop::portal_session()
}

pub(crate) fn ignored(program: &str, rules: &[String]) -> bool {
    fn normalize(text: &str) -> String {
        let p = text.trim().trim_matches('"').replace('\\', "/");
        if cfg!(target_os = "linux") {
            p
        } else {
            p.to_lowercase()
        }
    }
    let path = normalize(program);
    rules
        .iter()
        .flat_map(|r| r.split([',', ';', '，', '\r', '\n']))
        .any(|r| {
            let pattern = normalize(r);
            if pattern.is_empty() {
                return false;
            }
            if pattern.contains(['*', '?', '[']) {
                wildcard(&path, &pattern)
            } else {
                path.ends_with(&pattern)
            }
        })
}
fn wildcard(text: &str, pattern: &str) -> bool {
    let chars: Vec<_> = text.chars().collect();
    let pattern: Vec<_> = pattern.chars().collect();
    let (mut p, mut i, mut star) = (0, 0, Some((0, 0)));
    while i < chars.len() {
        match pattern.get(p).copied() {
            Some('*') => {
                p += 1;
                star = Some((p, i));
                continue;
            }
            Some('?') => {
                p += 1;
                i += 1;
                continue;
            }
            Some('[') => {
                let mut end = p + 1;
                let invert = pattern.get(end) == Some(&'^');
                end += usize::from(invert);
                let mut hit = false;
                while end < pattern.len() && pattern[end] != ']' {
                    if end + 2 < pattern.len() && pattern[end + 1] == '-' && pattern[end + 2] != ']'
                    {
                        hit |= (pattern[end]..=pattern[end + 2]).contains(&chars[i]);
                        end += 3;
                    } else {
                        hit |= pattern[end] == chars[i];
                        end += 1;
                    }
                }
                if end < pattern.len() && hit != invert {
                    p = end + 1;
                    i += 1;
                    continue;
                }
            }
            Some(c) if c == chars[i] => {
                p += 1;
                i += 1;
                continue;
            }
            _ => (),
        }
        let Some((resume, start)) = star else {
            return false;
        };
        p = resume;
        i = start + 1;
        star = Some((p, i));
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(windows)]
mod platform {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HWND, POINT},
        System::LibraryLoader::GetModuleHandleW,
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        },
        UI::Input::KeyboardAndMouse::GetAsyncKeyState,
        UI::WindowsAndMessaging::{
            CallNextHookEx, GetCursorPos, GetForegroundWindow, GetWindowThreadProcessId,
            MsgWaitForMultipleObjectsEx, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
            WindowFromPoint, HHOOK, MSG, MSLLHOOKSTRUCT, MWMO_INPUTAVAILABLE, PM_REMOVE,
            QS_ALLINPUT, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
            WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
        },
    };
    pub(super) fn pressed(key: i32) -> bool {
        unsafe { GetAsyncKeyState(key) < 0 }
    }
    fn program(hwnd: HWND) -> Option<String> {
        unsafe {
            let mut pid = 0;
            if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 {
                return None;
            }
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
            CloseHandle(process);
            (ok != 0).then(|| String::from_utf16_lossy(&path[..len as usize]))
        }
    }
    pub(super) fn foreground() -> Option<String> {
        program(unsafe { GetForegroundWindow() })
    }
    #[derive(Default)]
    pub(super) struct PointerPolicy {
        last: Option<HWND>,
        excluded: bool,
    }
    impl PointerPolicy {
        pub(super) fn blocked(&mut self, [x, y]: [i32; 2], rules: &[String]) -> bool {
            let current = unsafe { WindowFromPoint(POINT { x, y }) };
            if self.last != Some(current) {
                self.last = Some(current);
                self.excluded = program(current)
                    .or_else(foreground)
                    .is_some_and(|path| super::ignored(&path, rules));
            }
            self.excluded
        }
    }
    pub(super) fn fullscreen() -> bool {
        ritsukage_tray_core::foreground_is_fullscreen()
    }
    fn modifiers() -> u8 {
        u8::from(pressed(17))
            | (u8::from(pressed(16)) << 1)
            | (u8::from(pressed(18)) << 2)
            | (u8::from(pressed(91) || pressed(92)) << 3)
    }
    #[derive(Default)]
    struct Buttons {
        held: u8,
        events: VecDeque<([i32; 2], u8, u8)>,
    }
    thread_local! {
        static BUTTONS: RefCell<Buttons> = RefCell::new(Buttons::default());
    }
    // WH_MOUSE_LL runs on the thread that installed the hook. Keep the callback
    // bounded and defer all desktop lookups and repaint requests to the worker.
    unsafe extern "system" fn mouse(code: i32, message: usize, data: isize) -> isize {
        if code >= 0 {
            let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
            if event.flags & 3 == 0 {
                BUTTONS.with_borrow_mut(|input| {
                    let msg = message as u32;
                    let bit = match msg {
                        WM_LBUTTONDOWN | WM_LBUTTONUP => 1,
                        WM_RBUTTONDOWN | WM_RBUTTONUP => 2,
                        WM_MBUTTONDOWN | WM_MBUTTONUP => 4,
                        WM_XBUTTONDOWN | WM_XBUTTONUP => {
                            if (event.mouseData >> 16) == 1 {
                                8
                            } else {
                                16
                            }
                        }
                        WM_MOUSEMOVE if input.held != 0 => 0,
                        _ => return,
                    };
                    if matches!(
                        msg,
                        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                    ) {
                        input.held |= bit;
                    } else {
                        input.held &= !bit;
                    }
                    input
                        .events
                        .push_back(([event.pt.x, event.pt.y], modifiers(), input.held));
                });
            }
        }
        unsafe { CallNextHookEx(null_mut(), code, message, data) }
    }

    pub(super) struct Pointer(HHOOK);
    impl Drop for Pointer {
        fn drop(&mut self) {
            unsafe {
                UnhookWindowsHookEx(self.0);
            }
        }
    }
    impl Pointer {
        pub(super) fn new() -> Option<Self> {
            let hook =
                unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0) };
            (!hook.is_null()).then_some(Self(hook))
        }
        pub(super) fn read(&mut self) -> Option<([i32; 2], u8, u8)> {
            if let Some(event) = BUTTONS.with_borrow_mut(|input| input.events.pop_front()) {
                return Some(event);
            }
            let wait = BUTTONS.with_borrow(|input| if input.held == 0 { 100 } else { 20 });
            let mut msg = MSG::default();
            unsafe {
                MsgWaitForMultipleObjectsEx(0, null(), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {}
            }
            // A user can finish a gesture by releasing a modifier without moving.
            BUTTONS.with_borrow_mut(|input| {
                input.events.pop_front().or_else(|| {
                    if input.held == 0 {
                        return None;
                    }
                    let mut p = POINT::default();
                    (unsafe { GetCursorPos(&mut p) } != 0).then_some((
                        [p.x, p.y],
                        modifiers(),
                        input.held,
                    ))
                })
            })
        }
    }
}
#[cfg(not(windows))]
mod platform {
    fn active() -> Option<ritsukage_desktop::WindowInfo> {
        ritsukage_desktop::window_details()
            .ok()?
            .into_iter()
            .find(|window| window.focused)
    }
    pub(super) fn foreground() -> Option<String> {
        let window = active()?;
        #[cfg(target_os = "linux")]
        if let Ok(file) = std::fs::read_link(format!("/proc/{}/exe", window.pid)) {
            return Some(file.to_string_lossy().into_owned());
        }
        #[cfg(target_os = "macos")]
        {
            extern "C" {
                fn proc_pidpath(pid: i32, buf: *mut u8, size: u32) -> i32;
            }
            let mut buf = [0u8; 4096];
            let n = unsafe { proc_pidpath(window.pid as i32, buf.as_mut_ptr(), buf.len() as u32) };
            if n > 0 {
                return Some(
                    String::from_utf8_lossy(&buf[..n as usize])
                        .trim_end_matches('\0')
                        .into(),
                );
            }
        }
        Some(window.app_name)
    }
    #[derive(Default)]
    pub(super) struct PointerPolicy;
    impl PointerPolicy {
        pub(super) fn blocked(&mut self, _: [i32; 2], rules: &[String]) -> bool {
            foreground().is_some_and(|path| super::ignored(&path, rules))
        }
    }
    pub(super) fn fullscreen() -> bool {
        let Some(window) = active() else { return false };
        ritsukage_desktop::monitor_details().is_ok_and(|screens| {
            screens.into_iter().any(|m| {
                window.x == m.x
                    && window.y == m.y
                    && window.width == m.width
                    && window.height == m.height
            })
        })
    }
    #[cfg(target_os = "linux")]
    pub(crate) use linux::side_buttons;
    #[cfg(target_os = "linux")]
    pub(super) use linux::{keypad, Pointer};
    #[cfg(target_os = "linux")]
    mod linux {
        use x11rb::{
            connection::Connection,
            protocol::{
                xinput::{ConnectionExt as _, Device, DeviceId, DeviceType},
                xproto::{ConnectionExt as _, GetKeyboardMappingReply, Window},
            },
            rust_connection::RustConnection,
        };

        struct Keyboard {
            connection: RustConnection,
            mapping: GetKeyboardMappingReply,
        }
        impl Keyboard {
            fn new() -> Option<Self> {
                if !crate::global_gesture::supported() {
                    return None;
                }
                let (connection, _) = x11rb::connect(None).ok()?;
                let setup = connection.setup();
                let min = setup.min_keycode;
                let mapping = connection
                    .get_keyboard_mapping(min, setup.max_keycode - min + 1)
                    .ok()?
                    .reply()
                    .ok()?;
                Some(Self {
                    connection,
                    mapping,
                })
            }
            fn down(&self, sym: u32) -> Option<bool> {
                let index = self
                    .mapping
                    .keysyms
                    .chunks(self.mapping.keysyms_per_keycode as usize)
                    .position(|codes| codes.contains(&sym))?;
                let key = self.connection.setup().min_keycode as usize + index;
                let state = self.connection.query_keymap().ok()?.reply().ok()?;
                Some(state.keys[key / 8] & (1 << (key % 8)) != 0)
            }
        }
        pub(crate) fn keypad(vk: i32) -> bool {
            let sym = match vk {
                96..=105 => 0xffb0 + (vk - 96) as u32,
                109 => 0xffad,
                107 => 0xffab,
                111 => 0xffaf,
                110 => 0xffae,
                _ => return false,
            };
            thread_local! {
                static KEYMAP: Option<Keyboard> = Keyboard::new();
            }
            KEYMAP.with(|d| d.as_ref().and_then(|k| k.down(sym)).unwrap_or(false))
        }

        pub(crate) fn side_buttons() -> bool {
            static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            *AVAILABLE.get_or_init(|| {
                crate::global_gesture::supported()
                    && Pointer::new().is_some_and(|pointer| pointer.device.is_some())
            })
        }
        fn master_pointer(connection: &RustConnection) -> Option<DeviceId> {
            let version = connection
                .xinput_xi_query_version(2, 0)
                .ok()?
                .reply()
                .ok()?;
            if version.major_version < 2 {
                return None;
            }
            let client = connection
                .xinput_xi_get_client_pointer(x11rb::NONE)
                .ok()?
                .reply()
                .ok()?;
            if client.set {
                return Some(client.deviceid);
            }
            connection
                .xinput_xi_query_device(Device::ALL_MASTER)
                .ok()?
                .reply()
                .ok()?
                .infos
                .into_iter()
                .find(|device| device.enabled && device.type_ == DeviceType::MASTER_POINTER)
                .map(|device| device.deviceid)
        }
        fn bits(mask: u32, order: &[u8]) -> u8 {
            order.iter().enumerate().fold(0u8, |v, (i, &shift)| {
                v | ((((mask >> shift) & 1) as u8) << i)
            })
        }

        pub(crate) struct Pointer {
            connection: RustConnection,
            root: Window,
            device: Option<DeviceId>,
        }
        impl Pointer {
            pub(crate) fn new() -> Option<Self> {
                let (connection, screen) = x11rb::connect(None).ok()?;
                let root = connection.setup().roots[screen].root;
                let device = master_pointer(&connection);
                Some(Self {
                    connection,
                    root,
                    device,
                })
            }
            pub(crate) fn read(&mut self) -> Option<([i32; 2], u8, u8)> {
                if let Some(device) = self.device {
                    let p = self
                        .connection
                        .xinput_xi_query_pointer(self.root, device)
                        .ok()?
                        .reply()
                        .ok()?;
                    // XI2 uses signed 16.16 coordinates and one bit per button number.
                    return p.same_screen.then(|| {
                        (
                            [p.root_x >> 16, p.root_y >> 16],
                            bits(p.mods.effective, &[2, 0, 3, 6]),
                            bits(p.buttons.first().copied().unwrap_or(0), &[1, 3, 2, 8, 9]),
                        )
                    });
                }
                let p = self
                    .connection
                    .query_pointer(self.root)
                    .ok()?
                    .reply()
                    .ok()?;
                let mask = u32::from(u16::from(p.mask));
                p.same_screen.then(|| {
                    (
                        [p.root_x.into(), p.root_y.into()],
                        bits(mask, &[2, 0, 3, 6]),
                        bits(mask, &[8, 10, 9]),
                    )
                })
            }
        }
    }
    #[cfg(target_os = "macos")]
    pub(super) fn keypad(vk: i32) -> bool {
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn CGEventSourceKeyState(source: i32, key: u16) -> bool;
        }
        let key = match vk {
            96..=105 => [82, 83, 84, 85, 86, 87, 88, 89, 91, 92][(vk - 96) as usize],
            109 => 78,
            107 => 69,
            111 => 75,
            110 => 65,
            _ => return false,
        };
        unsafe { CGEventSourceKeyState(0, key) }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub(super) fn keypad(_: i32) -> bool {
        false
    }
    #[cfg(target_os = "macos")]
    pub(super) struct Pointer;
    #[cfg(target_os = "macos")]
    impl Pointer {
        pub(super) fn new() -> Option<Self> {
            Some(Self)
        }
        pub(super) fn read(&mut self) -> Option<([i32; 2], u8, u8)> {
            #[link(name = "ApplicationServices", kind = "framework")]
            extern "C" {
                fn CGEventSourceButtonState(source: i32, button: u32) -> bool;
                fn CGEventSourceFlagsState(source: i32) -> u64;
            }
            let flags = unsafe { CGEventSourceFlagsState(0) };
            let mut mods = 0;
            for (i, flag) in [18, 17, 19, 20].into_iter().enumerate() {
                if flags & (1 << flag) != 0 {
                    mods |= 1 << i;
                }
            }
            let mut buttons = 0;
            for i in 0..5 {
                if unsafe { CGEventSourceButtonState(0, i) } {
                    buttons |= 1 << i;
                }
            }
            let (x, y) = ritsukage_desktop::cursor_position().ok()?;
            Some(([x, y], mods, buttons))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub(super) struct Pointer;
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    impl Pointer {
        pub(super) fn new() -> Option<Self> {
            None
        }
        pub(super) fn read(&mut self) -> Option<([i32; 2], u8, u8)> {
            None
        }
    }
}
pub(crate) fn foreground_program() -> Option<String> {
    platform::foreground()
}
pub(crate) fn foreground_is_fullscreen() -> bool {
    platform::fullscreen()
}
#[cfg(target_os = "linux")]
pub(crate) use platform::side_buttons;
pub(crate) use supported as keypad_supported;
pub(crate) fn keypad(key: egui::Key) -> bool {
    use egui::Key::*;
    let vk = match key {
        Num0 => 96,
        Num1 => 97,
        Num2 => 98,
        Num3 => 99,
        Num4 => 100,
        Num5 => 101,
        Num6 => 102,
        Num7 => 103,
        Num8 => 104,
        Num9 => 105,
        Minus => 109,
        Plus | Equals => 107,
        Slash => 111,
        Period => 110,
        _ => return false,
    };
    #[cfg(windows)]
    {
        platform::pressed(vk)
    }
    #[cfg(not(windows))]
    {
        platform::keypad(vk)
    }
}

#[derive(Default)]
struct Mailbox {
    preview: Option<[i32; 4]>,
    completed: Option<(String, [i32; 4])>,
    failed: bool,
}
#[derive(Default)]
pub(crate) struct MouseObserver {
    config: GlobalMouseSettings,
    disable_fullscreen: bool,
    disabled: bool,
    recording: bool,
    stop: Option<mpsc::Sender<()>>,
    mail: Arc<Mutex<Mailbox>>,
}
struct Drag {
    start: [i32; 2],
    modifiers: u8,
    button: u8,
    id: String,
    active: bool,
    show_preview: bool,
    policy: platform::PointerPolicy,
}
impl Drag {
    fn bounds(&self, [x, y]: [i32; 2]) -> [i32; 4] {
        let [a, b] = self.start;
        [
            a.min(x),
            b.min(y),
            (a - x).abs().max(1),
            (b - y).abs().max(1),
        ]
    }
}
impl MouseObserver {
    pub(crate) fn failed(&self) -> bool {
        self.mail.lock().unwrap().failed
    }
    fn start(&mut self, ctx: &Context, settings: &Settings, recording: bool) {
        let config = &settings.global_mouse;
        let disable_fullscreen = settings.disable_in_fullscreen;
        let bindings: Vec<_> = config
            .bindings
            .iter()
            .filter(|b| b.enabled)
            .filter_map(|b| {
                let saved = settings
                    .global_actions
                    .iter()
                    .find(|item| text(item, "Id") == b.action_id);
                let kind = match saved {
                    Some(item) if enabled(item, "Enabled") => saved_kind(item)?,
                    Some(_) => return None,
                    None => {
                        let name = b.action_id.strip_prefix("builtin.mouse.")?;
                        *Kind::ALL
                            .iter()
                            .find(|k| k.name().eq_ignore_ascii_case(name))?
                    }
                };
                if (settings.shortcuts_disabled && kind != Kind::ToggleGlobalShortcuts)
                    || (recording
                        && !matches!(
                            kind,
                            Kind::ToggleRecording
                                | Kind::StopRecording
                                | Kind::ToggleGlobalShortcuts
                        ))
                {
                    return None;
                }
                let region = (kind.screenshot().is_some() && !kind.direct())
                    || matches!(
                        kind,
                        Kind::SelectRegion | Kind::StartRecording | Kind::ToggleRecording
                    );
                let preview =
                    !recording && region && (config.show_mask || kind == Kind::Screenshot);
                Some((parse(&b.gesture)?, b.action_id.clone(), preview))
            })
            .collect();
        self.disabled = settings.shortcuts_disabled;
        self.recording = recording;
        self.config = config.clone();
        self.disable_fullscreen = disable_fullscreen;
        self.stop = None;
        self.mail = Default::default();
        if bindings.is_empty() || !supported() {
            return;
        }
        let wake = ctx.clone();
        let mail = self.mail.clone();
        let (stop, rx) = mpsc::channel();
        let exclusions = config.ignored_programs.clone();
        let worker = std::thread::Builder::new()
            .name("global-mouse".into())
            .spawn(move || {
                let Some(mut pointer) = platform::Pointer::new() else {
                    mail.lock().unwrap().failed = true;
                    wake.request_repaint_of(ViewportId::ROOT);
                    return;
                };
                let mut drag: Option<Drag> = None;
                let mut held = if cfg!(windows) { Some(0) } else { None };
                #[cfg(not(windows))]
                let mut interval = 8;
                loop {
                    #[cfg(not(windows))]
                    if !matches!(
                        rx.recv_timeout(Duration::from_millis(interval)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                    #[cfg(windows)]
                    if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                        break;
                    }
                    let Some((p, mods, buttons)) = pointer.read() else {
                        continue;
                    };
                    #[cfg(not(windows))]
                    {
                        interval = if mods == 0 && drag.is_none() { 24 } else { 8 };
                    }
                    let previous = held.replace(buttons);
                    if let Some(d) = &mut drag {
                        let bounds = d.bounds(p);
                        d.active |= if cfg!(windows) {
                            p != d.start
                        } else {
                            bounds[2] > 4 || bounds[3] > 4
                        };
                        let done = buttons & d.button == 0 || mods != d.modifiers;
                        if !exclusions.is_empty()
                            && (cfg!(windows) || done)
                            && d.policy.blocked(p, &exclusions)
                        {
                            if mail.lock().unwrap().preview.take().is_some() {
                                wake.request_repaint_of(ViewportId::ROOT);
                            }
                            drag = None;
                            continue;
                        }
                        if d.active && (d.show_preview || done) {
                            let mut messages = mail.lock().unwrap();
                            let preview = (!done).then_some(bounds);
                            if done || messages.preview != preview {
                                messages.preview = preview;
                                if done {
                                    messages.completed = Some((d.id.clone(), bounds));
                                }
                                drop(messages);
                                wake.request_repaint_of(ViewportId::ROOT);
                            }
                        }
                        if done {
                            drag = None;
                        }
                    } else if previous == Some(0) && buttons.count_ones() == 1 && mods != 0 {
                        let mut target = bindings
                            .iter()
                            .filter(|(gesture, _, _)| *gesture == (mods, buttons));
                        let Some((_, action, show_preview)) = target.next() else {
                            continue;
                        };
                        let mut policy = platform::PointerPolicy::default();
                        if target.next().is_some()
                            || (disable_fullscreen && platform::fullscreen())
                            || (!exclusions.is_empty() && policy.blocked(p, &exclusions))
                        {
                            continue;
                        }
                        drag = Some(Drag {
                            start: p,
                            modifiers: mods,
                            button: buttons,
                            id: action.clone(),
                            active: false,
                            show_preview: *show_preview,
                            policy,
                        });
                    }
                }
            });
        if worker.is_ok() {
            self.stop = Some(stop);
        } else {
            self.mail.lock().unwrap().failed = true;
        }
    }
}

impl CaptureApp {
    pub(super) fn poll_global_mouse(&mut self, ctx: &Context) {
        if self.tasks.should_exit() || self.settings_open || (self.busy() && !self.recording) {
            if !self.mouse_observer.config.bindings.is_empty() {
                self.mouse_observer.stop = None;
                self.mouse_observer.config = Default::default();
            }
            return;
        }
        if self.settings.global_mouse != self.mouse_observer.config
            || self.settings.disable_in_fullscreen != self.mouse_observer.disable_fullscreen
            || self.settings.shortcuts_disabled != self.mouse_observer.disabled
            || self.recording != self.mouse_observer.recording
        {
            self.mouse_observer
                .start(ctx, &self.settings, self.recording);
        }
        if self.mouse_observer.stop.is_none() {
            return;
        }
        let (finished, preview) = {
            let mut mail = self.mouse_observer.mail.lock().unwrap();
            (mail.completed.take(), mail.preview)
        };
        if let Some((id, bounds)) = finished {
            if let Err(message) = self.global_mouse_action(ctx, &id, bounds) {
                self.output_message = message;
            }
        } else if let Some([x, y, w, h]) = preview {
            let scale = ctx.pixels_per_point();
            let builder = ViewportBuilder::default()
                .with_active(false)
                .with_transparent(true)
                .with_mouse_passthrough(true)
                .with_always_on_top()
                .with_taskbar(false)
                .with_decorations(false)
                .with_clamp_size_to_monitor_size(false)
                .with_resizable(false)
                .with_position(egui::pos2(x as f32 / scale, y as f32 / scale))
                .with_inner_size(egui::vec2(w as f32 / scale, h as f32 / scale));
            let [a, r, g, b] = self.settings.appearance.accent.to_be_bytes();
            crate::show_viewport(
                ctx,
                ViewportId::from_hash_of("global-mouse-preview"),
                builder,
                |ui, _| {
                    let rect = ui.max_rect();
                    ui.painter().rect_filled(
                        rect,
                        0.,
                        egui::Color32::from_rgba_unmultiplied(r, g, b, 40),
                    );
                    ui.painter().rect_stroke(
                        rect,
                        0.,
                        egui::Stroke::new(2., egui::Color32::from_rgba_unmultiplied(r, g, b, a)),
                        egui::StrokeKind::Inside,
                    );
                },
            );
        }
    }
}
