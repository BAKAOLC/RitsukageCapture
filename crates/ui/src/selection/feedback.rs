use ritsukage_settings_core::CaptureSettings;

pub(crate) fn capture_sound(settings: &CaptureSettings, timing: u8) {
    if settings.sound_timing & timing == 0 {
        return;
    }
    static SHUTTER: &[u8] = include_bytes!("../../../../assets/screenshot.wav");
    #[cfg(windows)]
    {
        #[link(name = "winmm")]
        extern "system" {
            fn PlaySoundW(sound: *const u16, module: isize, flags: u32) -> i32;
        }
        // SND_MEMORY | SND_ASYNC | SND_NODEFAULT. WAV bytes live for the entire playback.
        unsafe {
            PlaySoundW(SHUTTER.as_ptr().cast(), 0, 0x0007);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::thread::Builder::new()
            .name("shutter".into())
            .spawn(|| {
                // The embedded file is PCM16 mono at the preview device's native 48 kHz.
                let stereo: Vec<_> = SHUTTER[44..]
                    .chunks_exact(2)
                    .flat_map(|s| {
                        let v = f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.;
                        [v, v]
                    })
                    .collect();
                let _ = ritsukage_review::play_effect(&stereo);
            });
    }
}

#[cfg(not(windows))]
#[derive(Default)]
pub(super) struct KeyGuard {}
#[cfg(not(windows))]
impl KeyGuard {
    pub(super) fn update(&mut self, _: &egui::Context, _: u8, _: bool) {}
}

#[cfg(windows)]
pub(super) use win::KeyGuard;
#[cfg(windows)]
mod win {
    use std::{cell::Cell, ptr::null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetForegroundWindow, GetWindowThreadProcessId, SetWindowsHookExW,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, LLKHF_UP, WH_KEYBOARD_LL,
    };

    // The low-level callback is invoked on the installing UI thread's message loop.
    // Store only the selected window and the two Win-key flags, never other input.
    #[derive(Default, Clone, Copy)]
    struct Suppression {
        window: isize,
        mask: u8,
        pressed: u8,
    }
    thread_local! {static ACTIVE:Cell<Suppression>=Cell::new(Suppression::default());}

    unsafe extern "system" fn suppress(code: i32, wparam: usize, lparam: isize) -> isize {
        if code >= 0 && lparam != 0 {
            let key = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
            let side = match key.vkCode {
                0x5b => 1,
                0x5c => 2,
                _ => 0,
            };
            if side != 0
                && ACTIVE.with(|slot| {
                    let mut state = slot.get();
                    let down = key.flags & LLKHF_UP == 0;
                    let handled = if down {
                        state.mask & side != 0
                            && unsafe { GetForegroundWindow() } as isize == state.window
                    } else {
                        state.pressed & side != 0
                    };
                    if handled {
                        if down {
                            state.pressed |= side;
                        } else {
                            state.pressed &= !side;
                        }
                        slot.set(state);
                    }
                    handled
                })
            {
                return 1;
            }
        }
        unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }

    #[derive(Default)]
    pub(crate) struct KeyGuard {
        hook: isize,
    }

    impl KeyGuard {
        pub(crate) fn update(&mut self, ctx: &egui::Context, mask: u8, positioned: bool) {
            if mask == 0 || !positioned || !ctx.input(|i| i.focused) {
                self.release();
                return;
            }
            if self.hook != 0 {
                return;
            }
            let window = unsafe { GetForegroundWindow() };
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(window, &mut pid);
            }
            if pid != std::process::id() {
                return;
            }
            let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(suppress), null_mut(), 0) };
            if !hook.is_null() {
                self.hook = hook as isize;
                ACTIVE.with(|slot| {
                    slot.set(Suppression {
                        window: window as isize,
                        mask,
                        pressed: 0,
                    })
                });
            }
        }
        fn release(&mut self) {
            if self.hook != 0 {
                ACTIVE.with(|slot| slot.set(Suppression::default()));
                unsafe {
                    UnhookWindowsHookEx(self.hook as HHOOK);
                }
                self.hook = 0;
            }
        }
    }
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            self.release();
        }
    }
}

#[derive(Default)]
pub(super) struct FocusState {
    active: bool,
}

impl FocusState {
    pub(super) fn cancel(&mut self, ctx: &egui::Context, enabled: bool) -> bool {
        if !enabled {
            self.active = false;
            return false;
        }
        if ctx.input(|i| i.focused) {
            self.active = true;
            return false;
        }
        if !self.active {
            return false;
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetWindowThreadProcessId,
            };
            let mut pid = 0;
            unsafe {
                GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
            }
            if pid == 0 || pid == std::process::id() {
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
                return false;
            }
        }
        #[cfg(not(windows))]
        if ctx.input(|i| i.raw.viewports.values().any(|v| v.focused == Some(true))) {
            return false;
        }
        true
    }
}
