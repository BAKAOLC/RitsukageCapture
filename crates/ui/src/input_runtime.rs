use super::{Context, Tool};
pub(crate) use crate::global_gesture::{foreground_program, ignored, MouseObserver};
use crate::global_gesture::{format_gesture, split, ALT, CTRL, SHIFT};
use egui::{Event, Key, Modifiers};
use ritsukage_settings_core::InputSettings;
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static CURRENT: RefCell<InputSettings> = RefCell::new(InputSettings::default());
    static SELECTION_KEYS: RefCell<HashMap<&'static str, String>> = RefCell::new(HashMap::new());
}
pub(crate) fn set_current(input: &InputSettings) {
    CURRENT.with_borrow_mut(|v| {
        if *v != *input {
            v.clone_from(input);
            SELECTION_KEYS.with_borrow_mut(HashMap::clear);
        }
    });
}
pub(crate) const COLOR_KEY: &str = "builtin.selection.cyclecolorformat.0";
pub(crate) fn current_gesture(binding: &Binding) -> Option<String> {
    CURRENT.with_borrow(|input| {
        input
            .gestures(binding.id, binding.default)
            .next()
            .map(display_gesture)
    })
}
pub(crate) fn selection_shortcuts(command: &str) -> String {
    if command.is_empty() {
        return String::new();
    }
    SELECTION_KEYS.with_borrow_mut(|shortcuts| {
        if shortcuts.is_empty() {
            CURRENT.with_borrow(|input| {
                for binding in BINDINGS {
                    let Some((name, _)) = binding
                        .id
                        .strip_prefix("builtin.selection.")
                        .and_then(|id| id.rsplit_once('.'))
                    else {
                        continue;
                    };
                    let keys = shortcuts.entry(name).or_default();
                    for key in input.gestures(binding.id, binding.default) {
                        if !keys.is_empty() {
                            keys.push_str(" / ");
                        }
                        keys.push_str(&display_gesture(key));
                    }
                }
            });
        }
        shortcuts.get(command).cloned().unwrap_or_default()
    })
}
pub(crate) fn shift_cycles_color() -> bool {
    CURRENT.with_borrow(|input| {
        input
            .gestures(COLOR_KEY, "Shift")
            .any(|s| s.eq_ignore_ascii_case("Shift"))
    })
}
pub(crate) fn remap_current(ctx: &Context, tool: Tool) {
    CURRENT.with_borrow(|input| remap(ctx, tool, input));
}
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Scope {
    Shared,
    Selection,
    Annotation,
    Pin,
    PinImage,
    PinText,
    PinDynamic,
    PinLive,
    Scroll,
    Image,
    Review,
    Script,
    Translate,
    Drawing,
}
use Scope::*;
impl Scope {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Shared => tr!(capture_and_pin),
            Selection => tr!(selection_tool),
            Annotation => tr!(screenshot_markup),
            Pin => tr!(pins),
            PinImage => tr!(image_pins),
            PinText => tr!(text_pins),
            PinDynamic => tr!(animated_pins),
            PinLive => tr!(live_pins),
            Scroll => tr!(scrolling_capture),
            Image => tr!(image_editing),
            Review => tr!(video_editing),
            Script => tr!(script_editing),
            Translate => tr!(translation),
            Drawing => tr!(recording_markup),
        }
    }
}
pub(crate) const SCOPES: &[Scope] = &[
    Shared, Selection, Annotation, Pin, PinImage, PinText, PinDynamic, PinLive, Scroll, Image,
    Review, Script, Translate, Drawing,
];

pub(crate) struct Binding {
    pub scope: Scope,
    pub id: &'static str,
    pub default: &'static str,
    label: fn() -> &'static str,
}
impl Binding {
    pub fn label(&self) -> &'static str {
        (self.label)()
    }
    fn applies_to(&self, scope: Scope) -> bool {
        self.scope == scope
            || (matches!(self.scope, Pin | Shared)
                && matches!(scope, PinImage | PinText | PinDynamic | PinLive))
            || (self.scope == Shared && matches!(scope, Selection | Scroll | Pin | Annotation))
            || (scope == Selection && self.scope == Annotation)
            || (scope == Scroll
                && matches!(
                    self.id,
                    "builtin.selection.confirm.0" | "builtin.selection.pin.0"
                ))
    }
    pub fn conflicts(&self, other: &Self) -> bool {
        self.id != other.id && (self.applies_to(other.scope) || other.applies_to(self.scope))
    }
    pub fn conflicts_on(&self, other: &Self, chord: Chord, mixed: bool) -> bool {
        self.conflicts(other)
            && !(self.scope != other.scope
                && (self.scope == Pin || other.scope == Pin)
                && parse(self.default, mixed) == Some(chord)
                && parse(other.default, mixed) == Some(chord))
    }
    fn command(&self) -> &'static str {
        match self.id {
            "builtin.longshot.toggleaxis" => "Alt+6",
            "builtin.selection.cyclecolorformat.0" => "H",
            _ => self.default,
        }
    }
}
macro_rules! bindings {
    ($($scope:ident { $($id:literal, $key:literal, $label:ident;)* })*) => {
        pub(crate) const BINDINGS: &[Binding] = &[$($(
            Binding {scope: $scope, id: $id, default: $key, label: ritsukage_locale::tr::$label},
        )*)*];
    }
}
bindings! {
Shared {
    "builtin.selection.cancel.0", "Escape", cancel;
    "builtin.selection.cancel.1", "Ctrl+W", close_window;
    "builtin.selection.copy.0", "Ctrl+C", copy;
    "builtin.selection.save.0", "Ctrl+S", save_as;
    "builtin.selection.quicksave.0", "Ctrl+Shift+S", quick_save;
    "builtin.selection.recognizetextandcopy.0", "Shift+C", recognize_and_copy_text;
}
Selection {
    "builtin.selection.confirm.0", "Enter", confirm_selection;
    "builtin.selection.clear.0", "Delete", clear_capture_region;
    "builtin.selection.clear.1", "Backspace", selection_clear_alternate;
    "builtin.selection.print.0", "Ctrl+P", print;
    "builtin.selection.pin.0", "Ctrl+T", pin;
    "builtin.selection.scrollvertical.0", "L", scrolling_capture;
    "builtin.selection.record.0", "G", record_screen;
    "builtin.selection.windowpin.0", "Alt+W", window_pin;
    "builtin.selection.translate.0", "Ctrl+Q", translate;
    "builtin.selection.recognizetable.0", "Shift+Q", recognize_table;
    "builtin.selection.recognizeformula.0", "Shift+F", recognize_formula;
    "builtin.selection.togglecodedetection.0", "Q", detect_codes;
    "builtin.selection.copycolor.0", "C", copy_color;
    "builtin.selection.togglecoordinatemode.0", "P", toggle_coordinates;
    "builtin.selection.refreshscreenshot.0", "F5", refresh_capture;
    "builtin.selection.togglecursor.0", "Backtick", toggle_cursor;
    "builtin.selection.cyclehints.0", "F1", cycle_hints;
    "builtin.selection.selectscreenorall.0", "Ctrl+A", select_screen_or_all;
    "builtin.selection.previousregion.0", "R", previous_region;
    "builtin.selection.nextregion.0", "Shift+R", next_region;
    "builtin.selection.previousscreenshot.0", "OemComma", previous_screenshot;
    "builtin.selection.nextscreenshot.0", "OemPeriod", next_screenshot;
    "builtin.selection.cyclesnapping.0", "Shift+Tab", toggle_snapping;
    "builtin.selection.cyclecolorformat.0", "Shift", cycle_color_format;
    "builtin.selection.togglecontrols.0", "Tab", toggle_controls;
    "builtin.selection.movepointer.up.0", "W", move_cursor_up;
    "builtin.selection.movepointer.left.0", "A", move_cursor_left;
    "builtin.selection.movepointer.down.0", "S", move_cursor_down;
    "builtin.selection.movepointer.right.0", "D", move_cursor_right;
    "builtin.selection.move.up.0", "Up", move_region_up;
    "builtin.selection.move.down.0", "Down", move_region_down;
    "builtin.selection.move.left.0", "Left", move_region_left;
    "builtin.selection.move.right.0", "Right", move_region_right;
    "builtin.selection.expand.up.0", "Ctrl+Up", extend_up;
    "builtin.selection.expand.down.0", "Ctrl+Down", extend_down;
    "builtin.selection.expand.left.0", "Ctrl+Left", extend_left;
    "builtin.selection.expand.right.0", "Ctrl+Right", extend_right;
    "builtin.selection.shrink.up.0", "Shift+Up", shrink_up;
    "builtin.selection.shrink.down.0", "Shift+Down", shrink_down;
    "builtin.selection.shrink.left.0", "Shift+Left", shrink_left;
    "builtin.selection.shrink.right.0", "Shift+Right", shrink_right;
}
Annotation {
    "builtin.selection.toggleannotationtoolbar.0", "Space", toggle_annotation_toolbar;
    "builtin.selection.tool.rectangle.0", "Shift+1", rectangle;
    "builtin.selection.tool.polyline.0", "Shift+2", polyline;
    "builtin.selection.tool.arrow.0", "Shift+3", arrow;
    "builtin.selection.tool.number.0", "Shift+4", number;
    "builtin.selection.tool.brush.0", "Shift+5", pen;
    "builtin.selection.tool.highlight.0", "Shift+6", marker;
    "builtin.selection.tool.mosaic.0", "Shift+7", mosaic;
    "builtin.selection.tool.text.0", "Shift+8", text_tool;
    "builtin.selection.tool.eraser.0", "Shift+9", eraser;
    "builtin.selection.tool.spotlight.0", "Shift+0", spotlight;
    "builtin.selection.tool.watermark.0", "Shift+Minus", watermark;
    "builtin.selection.tool.magnifier.0", "Shift+Equals", magnifier;
    "builtin.selection.tool.automosaic.0", "Shift+OpenBracket", privacy_detection;
    "builtin.selection.togglesecondaryediting.0", "Ctrl+E", edit_again;
    "builtin.selection.undo.0", "Ctrl+Z", undo;
    "builtin.selection.redo.0", "Ctrl+Y", redo;
    "builtin.selection.clearannotations.0", "Ctrl+Shift+Z", clear_markup;
}
Pin{
    "builtin.pinned.paste", "Ctrl+V", paste_and_replace;
    "builtin.pinned.wheel-up", "Equals", wheel_up;
    "builtin.pinned.wheel-down", "Minus", wheel_down;
    "builtin.pinned.window-shade", "Y", window_shadow;
    "builtin.pinned.configuration", "Ctrl+Shift+P", pin_settings;
    "builtin.pinned.through", "", click_through;
    "builtin.pinned.hide", "", hide;
    "builtin.pinned.hide-mark", "H", hide_annotations;
    "builtin.pinned.copy-plain-text", "Ctrl+Shift+C", copy_plain_text;
    "builtin.pinned.copy-html", "Ctrl+Alt+C", copy_html;
    "builtin.pinned.copy-file", "", copy_as_file;
    "builtin.pinned.annotate-toolbar", "Space", annotation_toolbar;
    "builtin.pinned.select-roi", "", select_thumbnail_region;
    "builtin.pinned.restore-roi", "", restore_region;
    "builtin.pinned.reset", "", reset;
    "builtin.pinned.select", "", multi_select;
    "builtin.pinned.selection-alignleft", "", align_left;
    "builtin.pinned.selection-aligncenter", "", center_horizontally;
    "builtin.pinned.selection-alignright", "", align_right;
    "builtin.pinned.selection-aligntop", "", align_top;
    "builtin.pinned.selection-alignmiddle", "", center_vertically;
    "builtin.pinned.selection-alignbottom", "", align_bottom;
    "builtin.pinned.selection-distributehorizontal", "", distribute_horizontally;
    "builtin.pinned.selection-distributevertical", "", distribute_vertically;
    "builtin.pinned.selection-compacthorizontal", "", pack_horizontally;
    "builtin.pinned.selection-compactvertical", "", pack_vertically;
    "builtin.pinned.selection-compact", "", compact_arrangement;
    "builtin.pinned.selection-save", "", save_selected_pins;
    "builtin.pinned.menu", "Apps", context_menu;
    "builtin.pinned.menu-alternate", "Shift+F10", pin_context_menu_alternate;
    "builtin.pinned.lock", "L", lock;
    "builtin.pinned.topmost", "T", always_on_top;
    "builtin.pinned.annotate", "Ctrl+E", annotate;
    "builtin.pinned.destroy", "Ctrl+D", destroy_pin;
    "builtin.pinned.destroy-alternate", "Shift+Escape", pin_destroy_alternate;
    "builtin.pinned.print", "Ctrl+P", print;
    "builtin.pinned.title", "F2", set_title;
    "builtin.pinned.new-group", "G", new_group;
    "builtin.pinned.hide-others", "V", hide_other_pins;
    "builtin.pinned.move-up", "Up", move_pin_up;
    "builtin.pinned.move-down", "Down", move_pin_down;
    "builtin.pinned.move-left", "Left", move_pin_left;
    "builtin.pinned.move-right", "Right", move_pin_right;
    "builtin.pinned.switch-next", "Tab", next_pin;
    "builtin.pinned.switch-previous", "Shift+Tab", previous_pin;
    "builtin.pinned.thumbnail", "R", thumbnail;
}
PinImage{
    "builtin.pinned.rotate-clockwise", "1", rotate_clockwise;
    "builtin.pinned.rotate-counterclockwise", "2", rotate_counterclockwise;
    "builtin.pinned.flip-horizontal", "3", flip_horizontally;
    "builtin.pinned.flip-vertical", "4", flip_vertically;
    "builtin.pinned.grayscale", "5", grayscale;
    "builtin.pinned.invert", "6", invert;
    "builtin.pinned.image.reset-processing", "0", reset_image;
    "builtin.pinned.image.opacity-decrease", "OpenBracket", decrease_opacity;
    "builtin.pinned.image.opacity-increase", "CloseBracket", increase_opacity;
    "builtin.pinned.image.brightness-increase", "7", increase_brightness;
    "builtin.pinned.image.brightness-decrease", "8", decrease_brightness;
    "builtin.pinned.image.select-all", "Ctrl+A", select_all_text;
    "builtin.pinned.image.text-selectable", "E", selectable_text;
    "builtin.pinned.image.qr", "Shift+D", recognize_barcode;
    "builtin.pinned.image.translate", "Ctrl+Q", translate_in_place;
    "builtin.pinned.image.table", "Shift+Q", table_recognition;
    "builtin.pinned.image.formula", "Shift+F", formula_recognition;
}
PinText{
    "builtin.pinned.text.selection", "", selectable_text;
    "builtin.pinned.text.ignore-format", "", ignore_formatting;
    "builtin.pinned.text.select-all", "", select_all_text;
}
PinDynamic{
    "builtin.dynamic.toggle", "Space", play_or_pause;
    "builtin.dynamic.next", "Right", next_frame;
    "builtin.dynamic.previous", "Left", previous_frame;
    "builtin.dynamic.speed-up", "Up", speed_up;
    "builtin.dynamic.speed-down", "Down", slow_down;
    "builtin.dynamic.speed-reset", "R", reset_speed;
}
PinLive{
    "builtin.window-roi.convert", "P", convert_to_image_pin;
    "builtin.window-roi.rotate-clockwise", "1", rotate_clockwise;
    "builtin.window-roi.rotate-counterclockwise", "2", rotate_counterclockwise;
    "builtin.window-roi.flip-horizontal", "3", flip_horizontally;
    "builtin.window-roi.flip-vertical", "4", flip_vertically;
    "builtin.window-roi.reset", "0", reset;
}
Scroll{
    "builtin.longshot.automatic", "Alt+1", automatic_scrolling;
    "builtin.longshot.crop-leading", "Alt+2", crop_leading_edge;
    "builtin.longshot.crop-trailing", "Alt+3", crop_trailing_edge;
    "builtin.longshot.start-stop", "Alt+4", start_or_stop;
    "builtin.longshot.edit", "Alt+5", edit;
    "builtin.longshot.toggleaxis", "", switch_direction;
    "builtin.longshot.pause", "Space", pause_or_resume;
    "builtin.longshot.undo", "Ctrl+Z", undo;
}
Image{
    "builtin.editor.open", "Ctrl+O", open;
    "builtin.editor.new", "Ctrl+N", new;
    "builtin.editor.save", "Ctrl+S", export;
    "builtin.editor.copy", "Ctrl+C", copy;
    "builtin.editor.paste", "Ctrl+V", paste;
    "builtin.editor.ribbon", "Ctrl+F1", toggle_ribbon;
    "builtin.editor.goto", "Ctrl+G", go_to_frame;
    "builtin.editor.extend-left", "Shift+Left", extend_to_previous_frame;
    "builtin.editor.extend-right", "Shift+Right", extend_to_next_frame;
    "builtin.editor.extend-first", "Shift+Home", extend_to_first_frame;
    "builtin.editor.extend-last", "Shift+End", extend_to_last_frame;
}
Review{
    "builtin.review.first", "Home", first_frame;
    "builtin.review.last", "End", last_frame;
    "builtin.review.play", "Space", play_or_pause;
    "builtin.review.previous", "Left", previous_frame;
    "builtin.review.next", "Right", next_frame;
    "builtin.review.in", "I", set_in_point;
    "builtin.review.out", "O", set_out_point;
    "builtin.review.save", "Ctrl+S", save_as;
    "builtin.review.save-as", "Ctrl+Shift+S", quick_save;
    "builtin.review.copy", "Ctrl+C", copy_file;
    "builtin.review.close", "Escape", close;
}
Script{
    "builtin.script.new", "Ctrl+N", new_file;
    "builtin.script.complete", "Ctrl+Space", complete;
    "builtin.script.open", "Ctrl+O", open;
    "builtin.script.folder", "Ctrl+Shift+O", open_folder;
    "builtin.script.save", "Ctrl+S", save;
    "builtin.script.save-as", "Ctrl+Shift+S", save_as;
    "builtin.script.next", "Ctrl+Tab", next_tab;
    "builtin.script.previous", "Ctrl+Shift+Tab", previous_tab;
    "builtin.script.close", "Ctrl+W", close_tab;
    "builtin.script.sidebar", "Ctrl+B", toggle_sidebar;
    "builtin.script.panel", "Ctrl+J", toggle_panel;
    "builtin.script.goto", "Ctrl+G", go_to_line;
    "builtin.script.quick-open", "Ctrl+P", quick_open;
    "builtin.script.find", "Ctrl+F", find;
    "builtin.script.problems", "Ctrl+Shift+M", problems;
    "builtin.script.output", "Ctrl+Shift+U", output;
    "builtin.script.run", "F5", debug_or_continue;
    "builtin.script.step", "F10", step;
    "builtin.script.breakpoint", "F9", toggle_breakpoint;
    "builtin.script.run-only", "Ctrl+F5", run;
    "builtin.script.stop", "Shift+F5", stop_debugging;
}
Translate{
    "builtin.translate.run", "Ctrl+Enter", translate;
}
Drawing{
    "builtin.live.exit", "Escape", close_markup;
    "builtin.live.undo", "Ctrl+Z", undo;
    "builtin.live.redo", "Ctrl+Y", redo;
    "builtin.live.rect", "Shift+1", rectangle;
    "builtin.live.line", "Shift+2", line;
    "builtin.live.arrow", "Shift+3", arrow;
    "builtin.live.pen", "Shift+5", pen;
    "builtin.live.marker", "Shift+6", marker;
    "builtin.live.text", "Shift+8", text_tool;
    "builtin.live.eraser", "Shift+9", eraser;
}
}
fn bits(modifiers: Modifiers) -> u8 {
    let cmd = if cfg!(target_os = "macos") {
        modifiers.command
    } else {
        modifiers.ctrl || modifiers.command
    };
    u8::from(cmd) | (u8::from(modifiers.shift) << 1) | (u8::from(modifiers.alt) << 2)
}
type Chord = (u8, Key, bool);
pub(crate) fn display_gesture(raw: &str) -> String {
    let Some((flags, key, pad)) = parse(raw, false) else {
        return raw.to_owned();
    };
    let key = match key {
        Key::Minus => "-",
        Key::Equals => "=",
        Key::Backtick => "`",
        Key::Comma => ",",
        Key::Period => ".",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backslash => "\\",
        Key::Slash => "/",
        Key::Semicolon => ";",
        Key::Quote => "'",
        _ => key.name(),
    };
    let name = if pad {
        format!("NumPad{key}")
    } else {
        key.to_owned()
    };
    let formatted = format_gesture(flags, &name);
    if cfg!(target_os = "macos") {
        formatted.replace("Ctrl+", "Cmd+")
    } else {
        formatted
    }
}

fn pressed_key(event: &Event) -> Option<(u8, Key, bool)> {
    match event {
        Event::Copy => Some((CTRL, Key::C, false)),
        Event::Cut => Some((CTRL, Key::X, false)),
        Event::Paste(_) | Event::PasteImage(_) => Some((CTRL, Key::V, false)),
        Event::Key {
            key,
            physical_key,
            modifiers,
            pressed: true,
            repeat,
        } => {
            let key = match physical_key {
                Some(
                    physical @ (Key::Num0
                    | Key::Num1
                    | Key::Num2
                    | Key::Num3
                    | Key::Num4
                    | Key::Num5
                    | Key::Num6
                    | Key::Num7
                    | Key::Num8
                    | Key::Num9
                    | Key::Minus
                    | Key::Equals
                    | Key::OpenBracket
                    | Key::CloseBracket),
                ) if modifiers.shift => *physical,
                _ => *key,
            };
            Some((bits(*modifiers), key, *repeat))
        }
        _ => None,
    }
}

pub(crate) fn gesture(event: &Event) -> Option<String> {
    let (flags, key, repeat) = pressed_key(event)?;
    if repeat {
        return None;
    }
    if crate::global_gesture::keypad(key) {
        return Some(format_gesture(flags, &format!("NumPad{}", key.name())));
    }
    Some(format_gesture(flags, key.name()))
}

pub(crate) fn parse(text: &str, mixing: bool) -> Option<Chord> {
    if let Some(prefix) = text.trim().strip_suffix('+') {
        return parse(&format!("{prefix}Equals"), mixing);
    }
    let (mut bits, key) = split(text)?;
    if bits & crate::global_gesture::META != 0 {
        if !cfg!(target_os = "macos") {
            return None;
        }
        bits = (bits & !crate::global_gesture::META) | CTRL;
    }
    let keypad = !mixing
        && (key.starts_with("NumPad") || matches!(key, "Subtract" | "Add" | "Decimal" | "Divide"));
    let key = key.strip_prefix("NumPad").unwrap_or(key);
    let key = match key {
        "Back" => Key::Backspace,
        "OemMinus" | "Subtract" => Key::Minus,
        "OemPlus" => Key::Equals,
        "Add" => Key::Plus,
        "OemTilde" => Key::Backtick,
        "OemOpenBrackets" => Key::OpenBracket,
        "OemCloseBrackets" => Key::CloseBracket,
        "OemComma" => Key::Comma,
        "OemPeriod" | "Decimal" => Key::Period,
        "OemQuestion" | "Divide" => Key::Slash,
        "OemSemicolon" => Key::Semicolon,
        "OemPipe" => Key::Backslash,
        "OemQuotes" => Key::Quote,
        s if s.len() == 2 && s.starts_with('D') && s.as_bytes()[1].is_ascii_digit() => {
            Key::from_name(&s[1..])?
        }
        _ => Key::from_name(key)?,
    };
    Some((bits, key, keypad))
}

pub(crate) fn pin_gesture(scope: Scope, settings: &InputSettings, hint: &str) -> Option<String> {
    let binding = BINDINGS
        .iter()
        .filter(|binding| binding.applies_to(scope))
        .filter(|binding| binding.id == hint || (!hint.is_empty() && binding.default == hint))
        .max_by_key(|binding| binding.scope == scope)?;
    let mixed = settings.mixing_keypad_main_keyboard || !crate::global_gesture::keypad_supported();
    settings
        .gestures(binding.id, binding.default)
        .find(|gesture| {
            if scope != PinDynamic || binding.scope != Pin {
                return true;
            }
            parse(gesture, mixed)
                .is_some_and(|chord| pin_action(scope, settings, chord, mixed) == Some(binding.id))
        })
        .map(display_gesture)
}

fn pin_action(
    scope: Scope,
    settings: &InputSettings,
    chord: Chord,
    mixed: bool,
) -> Option<&'static str> {
    BINDINGS
        .iter()
        .filter(|binding| binding.applies_to(scope))
        .filter(|binding| {
            settings
                .gestures(binding.id, binding.default)
                .any(|gesture| parse(gesture, mixed) == Some(chord))
        })
        .max_by_key(|binding| binding.scope == scope)
        .map(|binding| binding.id)
}

pub(crate) fn pin_commands(
    ctx: &Context,
    scope: Scope,
    settings: &InputSettings,
) -> Vec<&'static str> {
    let mixed = settings.mixing_keypad_main_keyboard || !crate::global_gesture::keypad_supported();
    let mut commands = Vec::new();
    ctx.input_mut(|i| {
        i.events.retain_mut(|event| {
            let Some((flags, key, _)) = pressed_key(event) else {
                return true;
            };
            let keypad = !mixed && crate::global_gesture::keypad(key);
            let Some(id) = pin_action(scope, settings, (flags, key, keypad), mixed) else {
                return !matches!(event, Event::Copy);
            };
            commands.push(id);
            if id == "builtin.selection.copy.0" {
                *event = Event::Copy;
                return true;
            }
            false
        });
    });
    commands
}

fn modifiers(flags: u8) -> Modifiers {
    Modifiers {
        command: flags & CTRL != 0,
        ctrl: !cfg!(target_os = "macos") && flags & CTRL != 0,
        mac_cmd: cfg!(target_os = "macos") && flags & CTRL != 0,
        shift: flags & SHIFT != 0,
        alt: flags & ALT != 0,
    }
}

enum Dispatch {
    Keep,
    Suppress,
    Press(Chord),
}
fn resolve(scope: Scope, settings: &InputSettings, current: Chord) -> Dispatch {
    if settings.shortcuts.is_empty() && !current.2 && scope != Scroll {
        return Dispatch::Keep;
    }
    let mixed = settings.mixing_keypad_main_keyboard || !crate::global_gesture::keypad_supported();
    let mut result = Dispatch::Keep;
    for binding in BINDINGS.iter().filter(|b| b.applies_to(scope)) {
        let override_keys = settings.shortcuts.get(binding.id);
        if override_keys.is_none() && !binding.default.is_empty() && !current.2 {
            continue;
        }
        let Some(command) = parse(binding.command(), mixed) else {
            continue;
        };
        if override_keys
            .is_some_and(|keys| keys.iter().any(|key| parse(key, mixed) == Some(current)))
        {
            return Dispatch::Press(command);
        }
        if current.0 == command.0 && current.1 == command.1 {
            result = Dispatch::Suppress;
        }
    }
    result
}

pub(crate) fn remap(ctx: &Context, tool: Tool, settings: &InputSettings) {
    let scope = match tool {
        Tool::Screenshot => Selection,
        Tool::LongScreenshot => Scroll,
        Tool::ImageEditor | Tool::ImageDocument(_) | Tool::AnimationEditor => Image,
        Tool::VideoReview => Review,
        Tool::ScriptEditor => Script,
        Tool::Translation => Translate,
        Tool::Pins => Pin,
        Tool::QuickRecording | Tool::VideoRecording => Drawing,
        _ => return,
    };
    let editing = ctx.egui_wants_keyboard_input();
    if editing && !matches!(scope, Script | Translate) {
        return;
    }
    ctx.input_mut(|i| {
        let mut new_modifiers = None;
        let mut skip_text = false;
        i.events.retain_mut(|event| {
            let pending_text = std::mem::take(&mut skip_text);
            let Some((flags, key, repeat)) = pressed_key(event) else {
                return !(pending_text && matches!(event, Event::Text(_)));
            };
            if editing
                && flags & (CTRL | ALT) == 0
                && !matches!(
                    key,
                    Key::F1
                        | Key::F2
                        | Key::F3
                        | Key::F4
                        | Key::F5
                        | Key::F6
                        | Key::F7
                        | Key::F8
                        | Key::F9
                        | Key::F10
                        | Key::F11
                        | Key::F12
                )
            {
                return true;
            }
            let pad = !settings.mixing_keypad_main_keyboard && crate::global_gesture::keypad(key);
            let current = (flags, key, pad);
            let target = match resolve(scope, settings, current) {
                Dispatch::Suppress => {
                    skip_text = true;
                    return false;
                }
                Dispatch::Press(target) => target,
                Dispatch::Keep => current,
            };
            let (out_flags, out_key, _) = target;
            let output_copy =
                matches!(scope, Pin | Review) && out_flags == CTRL && out_key == Key::C;
            let clipboard_key =
                (scope == Image && out_flags == CTRL && matches!(out_key, Key::C | Key::V))
                    || (scope == Pin && out_flags == CTRL && out_key == Key::V);
            let shifted =
                scope == Drawing && matches!(event,Event::Key{key:logical,..} if *logical!=key);
            if current == target && !clipboard_key && !output_copy && !shifted {
                return true;
            }
            let mods = modifiers(out_flags);
            new_modifiers = Some(mods);
            skip_text = matches!(event, Event::Key { .. });
            *event = if output_copy {
                Event::Copy
            } else {
                Event::Key {
                    key: out_key,
                    physical_key: Some(out_key),
                    pressed: true,
                    repeat,
                    modifiers: mods,
                }
            };
            true
        });
        if let Some(mods) = new_modifiers {
            i.modifiers = mods;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_subtypes_take_priority_and_remapping_restores_the_shared_action() {
        let mut settings = InputSettings::default();
        let action = |scope, settings: &InputSettings, key: &str| {
            pin_action(scope, settings, parse(key, false).unwrap(), false)
        };
        assert_eq!(
            action(PinImage, &settings, "Right"),
            Some("builtin.pinned.move-right")
        );
        assert_eq!(
            action(PinDynamic, &settings, "Right"),
            Some("builtin.dynamic.next")
        );
        assert_eq!(
            action(PinImage, &settings, "Ctrl+Shift+P"),
            Some("builtin.pinned.configuration")
        );
        assert_eq!(
            action(PinLive, &settings, "1"),
            Some("builtin.window-roi.rotate-clockwise")
        );
        assert_eq!(
            action(PinImage, &settings, "Shift+D"),
            Some("builtin.pinned.image.qr")
        );
        assert_eq!(
            action(PinImage, &settings, "Ctrl+D"),
            Some("builtin.pinned.destroy")
        );
        assert_eq!(
            pin_gesture(PinDynamic, &settings, "builtin.pinned.thumbnail"),
            None
        );
        settings
            .shortcuts
            .insert("builtin.dynamic.speed-reset".into(), vec!["Ctrl+R".into()]);
        settings.shortcuts.insert(
            "builtin.pinned.text.ignore-format".into(),
            vec!["Ctrl+I".into()],
        );
        settings
            .shortcuts
            .insert("builtin.pinned.image.qr".into(), Vec::new());
        assert_eq!(
            action(PinDynamic, &settings, "Ctrl+R"),
            Some("builtin.dynamic.speed-reset")
        );
        assert_eq!(
            action(PinDynamic, &settings, "R"),
            Some("builtin.pinned.thumbnail")
        );
        assert_eq!(
            action(PinText, &settings, "Ctrl+I"),
            Some("builtin.pinned.text.ignore-format")
        );
        assert_eq!(action(PinImage, &settings, "Shift+D"), None);
    }

    #[test]
    fn only_native_dynamic_default_chords_may_overlap_pin_commands() {
        let get = |id: &str| BINDINGS.iter().find(|b| b.id == id).unwrap();
        let shared = get("builtin.pinned.annotate-toolbar");
        let dynamic = get("builtin.dynamic.toggle");
        assert!(!shared.conflicts_on(dynamic, parse("Space", false).unwrap(), false));
        assert!(shared.conflicts_on(dynamic, parse("F6", false).unwrap(), false));
        for binding in BINDINGS.iter().filter(|b| {
            matches!(b.scope, Pin | PinImage | PinLive | PinText | PinDynamic)
                && !b.default.is_empty()
        }) {
            assert!(parse(binding.default, false).is_some(), "{}", binding.id);
        }
    }

    #[test]
    fn remapped_copy_replaces_native_clipboard_events_in_shared_views() {
        let settings = InputSettings::from_legacy(&serde_json::json!({
            "SelectionShortcuts": {"builtin.selection.copy.0": ["Ctrl+K"]}
        }));
        for tool in [Tool::Screenshot, Tool::LongScreenshot, Tool::Pins] {
            let ctx = Context::default();
            let input = egui::RawInput {
                events: vec![
                    Event::Copy,
                    Event::Key {
                        key: Key::K,
                        physical_key: Some(Key::K),
                        pressed: true,
                        repeat: false,
                        modifiers: modifiers(CTRL),
                    },
                ],
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| {
                remap(ui.ctx(), tool, &settings);
                ui.input(|input| {
                    assert!(!input.key_pressed(Key::K));
                    assert_eq!(input.events.contains(&Event::Copy), tool == Tool::Pins);
                    assert_eq!(input.key_pressed(Key::C), tool != Tool::Pins);
                });
            });
            frame.textures_delta.clear();
        }
    }
}
