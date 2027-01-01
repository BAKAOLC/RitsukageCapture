use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;

mod keys;
mod menu;
pub use menu::{MenuItem, TrayAction, TrayAppearance, TrayMenu};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShortcutAction {
    Screenshot,
    CopySelection,
    SelectRegion,
    ToggleRecord,
    RestorePin,
    ClosePins,
    ShowDashboard,
    ToggleShortcuts,
    Settings,
    Preset(usize),
    Global(usize),
    QuickRecord,
    VideoRecord,
    Pause,
    Stop,
    Cancel,
    ClipboardPin,
    TogglePins,
    PinSelection,
    LongScreenshot,
}
#[derive(Debug, Error)]
pub enum TrayError {
    #[cfg(windows)]
    #[error("{}", tr!(tray_message_window_creation_failed))]
    WindowCreation,
    #[cfg(windows)]
    #[error("{}", tr!(tray_icon_add_failed))]
    IconUnavailable,
    #[error("{}: {}", tr!(system_tray_unavailable), .0)]
    Unavailable(String),
    #[error("{}: {}", tr!(shortcut_registration_failed), .0)]
    ShortcutRegistration(String),
    #[error("{}: {}", tr!(duplicate_shortcut), .0)]
    DuplicateShortcut(String),
    #[error("{}: {}", tr!(invalid_shortcut_format), .0)]
    InvalidShortcut(String),
}
/// Tray implementations own platform UI objects. Some backends, including
/// Linux KSNI, must remain on the UI thread, so this trait intentionally does
/// not require `Send`.
pub trait TrayService {
    fn install(&mut self) -> Result<(), TrayError>;
    fn update_menu(&mut self, menu: TrayMenu) -> Result<(), TrayError>;
    fn dispatch(&self, action: TrayAction) -> Result<(), TrayError>;
}
pub trait ShortcutService: Send {
    fn register(&mut self, action: ShortcutAction, gesture: &str) -> Result<(), TrayError>;
    fn unregister_all(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ShortcutGesture {
    pub modifiers: u32,
    pub key: u32,
}
impl ShortcutGesture {
    pub fn parse(value: &str) -> Result<Self, TrayError> {
        let mut modifiers = 0;
        let mut key = 0;
        for part in value.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_uppercase().as_str() {
                "CTRL" | "CONTROL" => modifiers |= 2,
                "SHIFT" => modifiers |= 4,
                "ALT" => modifiers |= 1,
                "WIN" | "WINDOWS" | "CMD" | "META" | "SUPER" => modifiers |= 8,
                token => {
                    if key != 0 {
                        return Err(TrayError::InvalidShortcut(value.into()));
                    }
                    key = if token.len() == 1 && token.as_bytes()[0].is_ascii_alphanumeric() {
                        u32::from(token.as_bytes()[0])
                    } else if let Some(number) = token
                        .strip_prefix('F')
                        .and_then(|n| n.parse::<u32>().ok())
                        .filter(|n| (1..=24).contains(n))
                    {
                        0x70 + number - 1
                    } else {
                        keys::virtual_key(token)
                            .ok_or_else(|| TrayError::InvalidShortcut(value.into()))?
                    };
                }
            }
        }
        if key == 0 {
            return Err(TrayError::InvalidShortcut(value.into()));
        }
        Ok(Self { modifiers, key })
    }
}

#[derive(Debug, Default)]
pub struct RegisteredShortcuts {
    bindings: HashMap<ShortcutGesture, ShortcutAction>,
}
impl RegisteredShortcuts {
    pub fn register(
        &mut self,
        action: ShortcutAction,
        gesture: &str,
    ) -> Result<ShortcutGesture, TrayError> {
        let parsed = ShortcutGesture::parse(gesture)?;
        if self.bindings.contains_key(&parsed) {
            return Err(TrayError::DuplicateShortcut(gesture.into()));
        }
        self.bindings.insert(parsed, action);
        Ok(parsed)
    }
    pub fn unregister_all(&mut self) {
        self.bindings.clear();
    }
    pub fn len(&self) -> usize {
        self.bindings.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }
    pub fn action(&self, gesture: ShortcutGesture) -> Option<ShortcutAction> {
        self.bindings.get(&gesture).copied()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedImage {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub visible: bool,
    pub topmost: bool,
    pub locked: bool,
    pub opacity: u8,
}
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct PinStore {
    next_id: u64,
    pins: HashMap<u64, PinnedImage>,
}
impl PinStore {
    pub fn pin(&mut self, width: u32, height: u32, rgba: Vec<u8>) -> Result<u64, TrayError> {
        let expected = width as usize * height as usize * 4;
        if expected == 0 || rgba.len() != expected {
            return Err(TrayError::Unavailable(
                tr!(pinned_image_size_mismatch).into(),
            ));
        }
        self.next_id = self.next_id.saturating_add(1).max(1);
        let id = self.next_id;
        self.pins.insert(
            id,
            PinnedImage {
                id,
                width,
                height,
                rgba,
                visible: true,
                topmost: true,
                locked: false,
                opacity: 255,
            },
        );
        Ok(id)
    }
    pub fn get(&self, id: u64) -> Option<&PinnedImage> {
        self.pins.get(&id)
    }
    pub fn get_mut(&mut self, id: u64) -> Option<&mut PinnedImage> {
        self.pins.get_mut(&id)
    }
    pub fn remove(&mut self, id: u64) -> Option<PinnedImage> {
        self.pins.remove(&id)
    }
    pub fn hide(&mut self, id: u64) -> bool {
        self.get_mut(id)
            .map(|p| {
                p.visible = false;
                true
            })
            .unwrap_or(false)
    }
    pub fn show(&mut self, id: u64) -> bool {
        self.get_mut(id)
            .map(|p| {
                p.visible = true;
                true
            })
            .unwrap_or(false)
    }
    pub fn set_topmost(&mut self, id: u64, value: bool) -> bool {
        self.get_mut(id)
            .map(|p| {
                p.topmost = value;
                true
            })
            .unwrap_or(false)
    }
    pub fn iter(&self) -> impl Iterator<Item = &PinnedImage> {
        self.pins.values()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod desktop_shortcuts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use desktop_shortcuts::{DesktopShortcuts, NativeBinding};
#[cfg(windows)]
mod windows_hotkeys;
#[cfg(windows)]
pub use windows_hotkeys::{foreground_is_fullscreen, WindowsGlobalHotkeys};
#[cfg(windows)]
mod windows_tray;
#[cfg(windows)]
pub use windows_tray::WindowsTray;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod desktop_tray;
#[cfg(target_os = "linux")]
pub use desktop_tray::DesktopTray as LinuxTray;
#[cfg(target_os = "macos")]
pub use desktop_tray::DesktopTray as MacosTray;
#[cfg(windows)]
mod windows_pins;
#[cfg(windows)]
pub use windows_pins::WindowsPinnedWindow;
#[cfg(not(windows))]
#[derive(Debug, Default)]
pub struct WindowsGlobalHotkeys;
#[cfg(not(windows))]
impl WindowsGlobalHotkeys {
    pub fn new<F>(_callback: F) -> Result<Self, TrayError>
    where
        F: Fn(ShortcutAction) + Send + Sync + 'static,
    {
        Err(TrayError::Unavailable(
            tr!(register_hotkey_requires_windows).into(),
        ))
    }
}
#[cfg(not(windows))]
impl ShortcutService for WindowsGlobalHotkeys {
    fn register(&mut self, _: ShortcutAction, _: &str) -> Result<(), TrayError> {
        Err(TrayError::Unavailable(
            tr!(register_hotkey_requires_windows).into(),
        ))
    }
    fn unregister_all(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_and_deduplicate() {
        let mut set = RegisteredShortcuts::default();
        set.register(ShortcutAction::Screenshot, "Ctrl+Shift+S")
            .unwrap();
        assert!(matches!(
            set.register(ShortcutAction::QuickRecord, "CTRL+SHIFT+S"),
            Err(TrayError::DuplicateShortcut(_))
        ));
    }
    #[test]
    fn pin_lifecycle() {
        let mut store = PinStore::default();
        let id = store.pin(2, 2, vec![255; 16]).unwrap();
        assert!(store.get(id).unwrap().visible);
        store.hide(id);
        assert!(!store.get(id).unwrap().visible);
        store.set_topmost(id, false);
        assert!(!store.get(id).unwrap().topmost);
        assert!(store.remove(id).is_some());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayMouseGesture {
    SingleClick,
    DoubleClick,
    MiddleClick,
}

#[derive(Debug, Default)]
pub struct TrayClickSequencer {
    pending_single: Option<TrayAction>,
    suppress_next_up: bool,
}
impl TrayClickSequencer {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn process_windows_message(
        &mut self,
        message: u32,
        single: TrayAction,
        double: TrayAction,
        middle: TrayAction,
    ) -> Option<TrayAction> {
        match message {
            0x0202 => {
                if self.suppress_next_up {
                    self.suppress_next_up = false;
                    None
                } else {
                    self.process_gesture(
                        TrayMouseGesture::SingleClick,
                        single,
                        double,
                        middle,
                        true,
                    )
                }
            }
            0x0203 => {
                self.suppress_next_up = true;
                self.process_gesture(TrayMouseGesture::DoubleClick, single, double, middle, true)
            }
            0x0208 => {
                self.process_gesture(TrayMouseGesture::MiddleClick, single, double, middle, true)
            }
            _ => None,
        }
    }
    pub fn process_gesture(
        &mut self,
        gesture: TrayMouseGesture,
        single: TrayAction,
        double: TrayAction,
        middle: TrayAction,
        supports_double_click: bool,
    ) -> Option<TrayAction> {
        if gesture == TrayMouseGesture::MiddleClick {
            return (middle != TrayAction::None).then_some(middle);
        }
        if gesture == TrayMouseGesture::DoubleClick {
            self.pending_single = None;
            return (double != TrayAction::None).then_some(double);
        }
        if single == TrayAction::None {
            return None;
        }
        if !supports_double_click || double == TrayAction::None {
            self.pending_single = None;
            return Some(single);
        }
        self.pending_single = Some(single);
        None
    }
    pub fn take_pending_single(&mut self) -> Option<TrayAction> {
        self.pending_single.take()
    }
}
