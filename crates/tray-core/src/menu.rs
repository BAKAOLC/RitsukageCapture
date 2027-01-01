//! The tray owns an immutable snapshot while the native menu tracks a click.
//! IDs map to actions in that snapshot, never to a mutable platform menu index.
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayAction {
    None,
    #[cfg(windows)]
    IconAvailable(bool),
    ShowDashboard,
    HideDashboard,
    OpenScreenshot,
    CopySelection,
    SelectRegion,
    ToggleRecord,
    LongScreenshot,
    PinSelection,
    QuickRecord,
    OpenRecorder,
    Pause,
    Stop,
    Cancel,
    ClipboardPin,
    ManagePins,
    CreateGroup,
    RestorePin,
    RestoreSession,
    TogglePins,
    ToggleOtherPins,
    SwitchGroup,
    ToggleMouseThrough,
    UnlockPins,
    ArrangePins,
    Thumbnail(bool),
    SavePins,
    ClosePins(bool),
    CloseAllPins(bool),
    Group {
        index: usize,
        revision: u64,
    },
    ToggleShortcuts,
    ToggleFullscreen,
    Preset(usize),
    Global(usize),
    ScriptEditor,
    AnimationEditor,
    ImageEditor,
    VideoReview,
    Settings,
    ClearHistory,
    OpenFolder,
    Help,
    DownloadUpdate,
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub action: TrayAction,
    pub label: String,
    pub hint: String,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub group_color: Option<u32>,
    pub children: Vec<MenuItem>,
}

impl MenuItem {
    pub fn new(action: TrayAction, label: impl Into<String>) -> Self {
        Self {
            action,
            label: label.into(),
            hint: String::new(),
            enabled: true,
            checked: None,
            group_color: None,
            children: vec![],
        }
    }

    pub fn separator() -> Self {
        Self::new(TrayAction::None, "").enabled(false)
    }

    pub fn submenu(label: impl Into<String>, children: Vec<Self>) -> Self {
        let mut item = Self::new(TrayAction::None, label);
        item.children = children;
        item
    }

    pub fn enabled(mut self, value: bool) -> Self {
        self.enabled = value;
        self
    }
    pub fn checked(mut self, value: bool) -> Self {
        self.checked = Some(value);
        self
    }
    pub fn hint(mut self, value: impl Into<String>) -> Self {
        self.hint = value.into();
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TrayAppearance {
    #[default]
    Original,
    Monochrome(u32),
    Hidden,
}

impl TrayAppearance {
    pub(crate) fn image(self) -> Result<image::RgbaImage, image::ImageError> {
        let mut icon = image::load_from_memory_with_format(
            include_bytes!("../../app/Icon.ico"),
            image::ImageFormat::Ico,
        )?
        .thumbnail(32, 32)
        .into_rgba8();
        if let Self::Monochrome(color) = self {
            let [a, r, g, b] = color.to_be_bytes();
            for p in icon.pixels_mut() {
                let alpha = (u16::from(p.0[3]) * u16::from(a) / 255) as u8;
                p.0 = [r, g, b, alpha];
            }
        }
        Ok(icon)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayMenu {
    pub appearance: TrayAppearance,
    pub dark: bool,
    pub accent: [u8; 3],
    pub gestures: [TrayAction; 3],
    pub items: Vec<MenuItem>,
}

impl Default for TrayMenu {
    fn default() -> Self {
        use TrayAction::*;
        Self {
            dark: false,
            accent: [0, 100, 250],
            appearance: TrayAppearance::Original,
            gestures: [OpenScreenshot, None, PinSelection],
            items: vec![
                MenuItem::new(ShowDashboard, tr!(show_dashboard)),
                MenuItem::new(Quit, tr!(quit)),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TrayAction::*;
    use crate::TrayClickSequencer;

    #[test]
    fn tray_gestures_do_not_start_a_second_selection() {
        let mut clicks = TrayClickSequencer::new();
        assert_eq!(
            clicks.process_windows_message(0x202, OpenScreenshot, None, PinSelection),
            Some(OpenScreenshot)
        );
        assert_eq!(
            clicks.process_windows_message(0x208, OpenScreenshot, None, PinSelection),
            Some(PinSelection)
        );
        for (message, expected) in [
            (0x202, Option::None),
            (0x203, Some(ShowDashboard)),
            (0x202, Option::None),
        ] {
            assert_eq!(
                clicks.process_windows_message(
                    message,
                    OpenScreenshot,
                    ShowDashboard,
                    PinSelection
                ),
                expected
            );
        }
        assert!(clicks.take_pending_single().is_none());
    }
}
