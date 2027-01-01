//! Saved shortcuts use the original HotkeyKeyMap virtual keys. The desktop
//! backends translate them to X11/portal names and physical Apple key codes.

// Virtual key, settings name, XKB name, keysym, Carbon code.
const KEYS: &[(u32, &str, &str, u32, Option<u32>)] = &[
    (0x03, "Cancel", "Cancel", 0xff69, None),
    (0x08, "Back", "BackSpace", 0xff08, Some(51)),
    (0x09, "Tab", "Tab", 0xff09, Some(48)),
    (0x0c, "Clear", "Clear", 0xff0b, Some(71)),
    (0x0d, "Enter", "Return", 0xff0d, Some(36)),
    (0x13, "Pause", "Pause", 0xff13, None),
    (0x14, "CapsLock", "Caps_Lock", 0xffe5, Some(57)),
    (0x1b, "Escape", "Escape", 0xff1b, Some(53)),
    (0x20, "Space", "space", 0x20, Some(49)),
    (0x21, "PageUp", "Prior", 0xff55, Some(116)),
    (0x22, "PageDown", "Next", 0xff56, Some(121)),
    (0x23, "End", "End", 0xff57, Some(119)),
    (0x24, "Home", "Home", 0xff50, Some(115)),
    (0x25, "Left", "Left", 0xff51, Some(123)),
    (0x26, "Up", "Up", 0xff52, Some(126)),
    (0x27, "Right", "Right", 0xff53, Some(124)),
    (0x28, "Down", "Down", 0xff54, Some(125)),
    (0x29, "Select", "Select", 0xff60, None),
    (0x2a, "Print", "Print", 0xff61, None),
    (0x2b, "Execute", "Execute", 0xff62, None),
    (0x2c, "PrintScreen", "Print", 0xff61, None),
    (0x2d, "Insert", "Insert", 0xff63, Some(114)),
    (0x2e, "Delete", "Delete", 0xffff, Some(117)),
    (0x2f, "Help", "Help", 0xff6a, Some(114)),
    (0x5d, "Apps", "Menu", 0xff67, None),
    (0x5f, "Sleep", "XF86Sleep", 0x1008ff2f, None),
    (0x60, "NumPad0", "KP_0", 0xffb0, Some(82)),
    (0x61, "NumPad1", "KP_1", 0xffb1, Some(83)),
    (0x62, "NumPad2", "KP_2", 0xffb2, Some(84)),
    (0x63, "NumPad3", "KP_3", 0xffb3, Some(85)),
    (0x64, "NumPad4", "KP_4", 0xffb4, Some(86)),
    (0x65, "NumPad5", "KP_5", 0xffb5, Some(87)),
    (0x66, "NumPad6", "KP_6", 0xffb6, Some(88)),
    (0x67, "NumPad7", "KP_7", 0xffb7, Some(89)),
    (0x68, "NumPad8", "KP_8", 0xffb8, Some(91)),
    (0x69, "NumPad9", "KP_9", 0xffb9, Some(92)),
    (0x6a, "Multiply", "KP_Multiply", 0xffaa, Some(67)),
    (0x6b, "Add", "KP_Add", 0xffab, Some(69)),
    (0x6c, "Separator", "KP_Separator", 0xffac, None),
    (0x6d, "Subtract", "KP_Subtract", 0xffad, Some(78)),
    (0x6e, "Decimal", "KP_Decimal", 0xffae, Some(65)),
    (0x6f, "Divide", "KP_Divide", 0xffaf, Some(75)),
    (0x90, "NumLock", "Num_Lock", 0xff7f, Some(71)),
    (0x91, "Scroll", "Scroll_Lock", 0xff14, None),
    (0xa6, "BrowserBack", "XF86Back", 0x1008ff26, None),
    (0xa7, "BrowserForward", "XF86Forward", 0x1008ff27, None),
    (0xa8, "BrowserRefresh", "XF86Refresh", 0x1008ff29, None),
    (0xa9, "BrowserStop", "XF86Stop", 0x1008ff28, None),
    (0xaa, "BrowserSearch", "XF86Search", 0x1008ff1b, None),
    (0xab, "BrowserFavorites", "XF86Favorites", 0x1008ff30, None),
    (0xac, "BrowserHome", "XF86HomePage", 0x1008ff18, None),
    (0xad, "VolumeMute", "XF86AudioMute", 0x1008ff12, Some(74)),
    (
        0xae,
        "VolumeDown",
        "XF86AudioLowerVolume",
        0x1008ff11,
        Some(73),
    ),
    (
        0xaf,
        "VolumeUp",
        "XF86AudioRaiseVolume",
        0x1008ff13,
        Some(72),
    ),
    (0xb0, "MediaNextTrack", "XF86AudioNext", 0x1008ff17, None),
    (
        0xb1,
        "MediaPreviousTrack",
        "XF86AudioPrev",
        0x1008ff16,
        None,
    ),
    (0xb2, "MediaStop", "XF86AudioStop", 0x1008ff15, None),
    (0xb3, "MediaPlayPause", "XF86AudioPlay", 0x1008ff14, None),
    (0xb4, "LaunchMail", "XF86Mail", 0x1008ff19, None),
    (0xb5, "SelectMedia", "XF86AudioMedia", 0x1008ff32, None),
    (0xb6, "LaunchApplication1", "XF86Launch0", 0x1008ff40, None),
    (0xb7, "LaunchApplication2", "XF86Launch1", 0x1008ff41, None),
    (0xba, "OemSemicolon", "semicolon", 0x3b, Some(41)),
    (0xbb, "OemPlus", "equal", 0x3d, Some(24)),
    (0xbc, "OemComma", "comma", 0x2c, Some(43)),
    (0xbd, "OemMinus", "minus", 0x2d, Some(27)),
    (0xbe, "OemPeriod", "period", 0x2e, Some(47)),
    (0xbf, "OemQuestion", "slash", 0x2f, Some(44)),
    (0xc0, "OemTilde", "grave", 0x60, Some(50)),
    (0xdb, "OemOpenBrackets", "bracketleft", 0x5b, Some(33)),
    (0xdc, "OemPipe", "backslash", 0x5c, Some(42)),
    (0xdd, "OemCloseBrackets", "bracketright", 0x5d, Some(30)),
    (0xde, "OemQuotes", "apostrophe", 0x27, Some(39)),
    (0xdf, "Oem8", "section", 0xa7, None),
    (0xe2, "OemBackslash", "less", 0x3c, Some(10)),
];

pub(super) fn virtual_key(token: &str) -> Option<u32> {
    let alias = match token {
        "RETURN" => "Enter",
        "ESC" => "Escape",
        "BACKSPACE" => "Back",
        "PRIOR" => "PageUp",
        "NEXT" => "PageDown",
        "CAPITAL" => "CapsLock",
        "SCROLLLOCK" => "Scroll",
        "SNAPSHOT" | "PRTSC" => "PrintScreen",
        "OEM1" | ";" => "OemSemicolon",
        "OEM2" | "/" => "OemQuestion",
        "OEM3" | "`" => "OemTilde",
        "OEM4" | "[" => "OemOpenBrackets",
        "OEM5" | "\\" => "OemPipe",
        "OEM6" | "]" => "OemCloseBrackets",
        "OEM7" | "'" => "OemQuotes",
        "OEM102" => "OemBackslash",
        "=" => "OemPlus",
        "," => "OemComma",
        "-" => "OemMinus",
        "." => "OemPeriod",
        _ => token,
    };
    if let [b'D', digit @ b'0'..=b'9'] = alias.as_bytes() {
        return Some(u32::from(*digit));
    }
    KEYS.iter()
        .find(|k| k.1.eq_ignore_ascii_case(alias))
        .map(|k| k.0)
}

#[cfg(target_os = "linux")]
pub(super) fn xkb(key: u32) -> Option<(u32, &'static str)> {
    KEYS.iter().find(|k| k.0 == key).map(|k| (k.3, k.2))
}

#[cfg(target_os = "macos")]
pub(super) fn carbon(key: u32) -> Option<u32> {
    KEYS.iter().find(|k| k.0 == key).and_then(|k| k.4)
}
