use serde::{Deserialize, Serialize};
use std::fmt;

pub const CTRL: u8 = 1;
pub const SHIFT: u8 = 2;
pub const ALT: u8 = 4;
pub const META: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Zoom,
    FineZoom,
    Opacity,
    Close,
    CopyClose,
    Destroy,
    Reset,
    SelectThumbnail,
    Thumbnail,
    MoveThumbnail,
    Copy,
    CopyText,
    Menu,
    Annotate,
    Move,
    MoveIgnoringText,
    DragContent,
    MultiSelect,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GestureKind {
    #[default]
    None,
    Wheel,
    LeftClick,
    RightClick,
    MiddleClick,
    LeftDoubleClick,
    RightDoubleClick,
    MiddleDoubleClick,
    X1Click,
    X2Click,
    X1DoubleClick,
    X2DoubleClick,
    LeftDrag,
    RightDrag,
    MiddleDrag,
    X1Drag,
    X2Drag,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gesture {
    pub modifiers: u8,
    pub kind: GestureKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MouseSettings {
    pub bindings: [Gesture; 18],
}

use GestureKind::*;
use MouseAction::*;

pub const ACTIONS: [(MouseAction, &str); 18] = [
    (Zoom, "pinned.zoom"),
    (FineZoom, "pinned.fine-zoom"),
    (Opacity, "pinned.opacity"),
    (Close, "pinned.close"),
    (CopyClose, "pinned.copy-and-close"),
    (Destroy, "pinned.destroy"),
    (Reset, "pinned.reset"),
    (SelectThumbnail, "pinned.select-thumbnail-region"),
    (Thumbnail, "pinned.thumbnail"),
    (MoveThumbnail, "pinned.move-thumbnail-region"),
    (Copy, "pinned.copy"),
    (CopyText, "pinned.copy-text"),
    (Menu, "pinned.menu"),
    (Annotate, "pinned.annotation-toolbar"),
    (Move, "pinned.move"),
    (MoveIgnoringText, "pinned.move-ignoring-text"),
    (DragContent, "pinned.drag-content"),
    (MultiSelect, "pinned.multi-select"),
];

impl MouseAction {
    pub fn kinds(self) -> &'static [GestureKind] {
        match self {
            Zoom | FineZoom | Opacity => &[None, Wheel],
            SelectThumbnail | MoveThumbnail | Move | MoveIgnoringText | DragContent => {
                &[None, LeftDrag, RightDrag, MiddleDrag, X1Drag, X2Drag]
            }
            _ => &[
                None,
                LeftClick,
                RightClick,
                MiddleClick,
                LeftDoubleClick,
                RightDoubleClick,
                MiddleDoubleClick,
                X1Click,
                X2Click,
                X1DoubleClick,
                X2DoubleClick,
            ],
        }
    }
}

impl Default for MouseSettings {
    fn default() -> Self {
        Self {
            bindings: ACTIONS.map(|(action, _)| {
                let (modifiers, kind) = match action {
                    Zoom => (0, Wheel),
                    FineZoom => (ALT, Wheel),
                    Opacity => (CTRL, Wheel),
                    Close => (0, LeftDoubleClick),
                    Reset => (0, MiddleClick),
                    SelectThumbnail => (0, RightDrag),
                    Thumbnail => (SHIFT, LeftDoubleClick),
                    MoveThumbnail => (SHIFT, LeftDrag),
                    CopyText => (SHIFT, RightClick),
                    Menu => (0, RightClick),
                    Move => (0, LeftDrag),
                    MoveIgnoringText => (ALT, LeftDrag),
                    DragContent => (CTRL, LeftDrag),
                    MultiSelect => (CTRL, LeftClick),
                    CopyClose | Destroy | Copy | Annotate => (0, None),
                };
                Gesture { modifiers, kind }
            }),
        }
    }
}

impl fmt::Display for Gesture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (bit, label) in [
            (CTRL, "Ctrl+"),
            (SHIFT, "Shift+"),
            (ALT, "Alt+"),
            (META, "Meta+"),
        ] {
            if self.modifiers & bit != 0 {
                f.write_str(label)?;
            }
        }
        write!(f, "{:?}", self.kind)
    }
}

impl MouseSettings {
    pub fn from_legacy(settings: &serde_json::Value) -> Self {
        let mut result = Self::default();
        let Some(overrides) = crate::property(settings, "MouseShortcuts") else {
            return result;
        };
        for (action, id) in ACTIONS {
            let Some(items) = crate::property(overrides, id).and_then(|v| v.as_array()) else {
                continue;
            };
            let slot = &mut result.bindings[action as usize];
            if items.is_empty() {
                *slot = Gesture::default();
                continue;
            }
            let Some(text) = items[0].as_str() else {
                continue;
            };
            let mut parts = text.rsplit('+').map(str::trim);
            let name = parts.next().unwrap_or_default();
            let Some(&kind) = action
                .kinds()
                .iter()
                .find(|kind| format!("{kind:?}").eq_ignore_ascii_case(name))
            else {
                continue;
            };
            let modifiers = parts.try_fold(0, |bits, part| {
                let bit = match part.to_ascii_lowercase().as_str() {
                    "ctrl" | "control" => CTRL,
                    "alt" => ALT,
                    "shift" => SHIFT,
                    "cmd" | "meta" | "win" => META,
                    _ => return Option::None,
                };
                (bits & bit == 0).then_some(bits | bit)
            });
            if let Some(modifiers) = modifiers {
                *slot = Gesture { kind, modifiers };
            }
        }
        if result.valid() {
            result
        } else {
            Self::default()
        }
    }
    pub fn resolve(&self, gesture: Gesture) -> Option<MouseAction> {
        if gesture.kind == None {
            return Option::None;
        }
        self.bindings
            .iter()
            .position(|g| *g == gesture)
            .map(|index| ACTIONS[index].0)
    }
    pub fn conflict(&self, action: MouseAction) -> Option<MouseAction> {
        let gesture = self.bindings[action as usize];
        if gesture.kind == None {
            return Option::None;
        }
        ACTIONS
            .iter()
            .map(|&(a, _)| a)
            .find(|other| *other != action && self.bindings[*other as usize] == gesture)
    }
    pub fn valid(&self) -> bool {
        ACTIONS.iter().all(|&(a, _)| {
            let g = self.bindings[a as usize];
            a.kinds().contains(&g.kind)
                && !(g.modifiers == 0 && g.kind == LeftClick)
                && self.conflict(a).is_none()
        })
    }
}
