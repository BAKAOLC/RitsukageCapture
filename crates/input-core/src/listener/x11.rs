use super::{
    shortcuts::{Shortcuts, COMMANDS, NAVIGATION},
    InputError, Output, Stop,
};
use crate::keys::{ALT, CTRL, SHIFT, WIN};
use ritsukage_locale::tr;
use std::{sync::mpsc, time::Duration};
use x11rb::{
    connection::Connection,
    protocol::{
        xinput::{ConnectionExt as _, Device, EventMask, XIEventMask},
        xproto::{ConnectionExt as _, Window},
        Event,
    },
    rust_connection::RustConnection,
};

struct Desktop {
    connection: RustConnection,
    root: Window,
    positions: Vec<Option<u8>>,
    clicks: bool,
    shortcuts: Shortcuts,
}

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;

impl Desktop {
    fn open(output: &Output) -> ResultOf<Self> {
        if std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland"))
        {
            return Err(tr!(wayland_input_feedback_unavailable).into());
        }
        let (connection, screen) = x11rb::connect(None)?;
        let setup = connection.setup();
        let root = setup.roots[screen].root;
        let mut positions = Vec::new();
        if output.wants_keys() {
            let min = setup.min_keycode;
            let mapping = connection
                .get_keyboard_mapping(min, setup.max_keycode - min + 1)?
                .reply()?;
            for (_, _, sym) in NAVIGATION.iter().chain(COMMANDS) {
                positions.push(
                    mapping
                        .keysyms
                        .chunks(mapping.keysyms_per_keycode as usize)
                        .position(|row| row.contains(sym))
                        .map(|i| min + i as u8),
                );
            }
        }
        let desktop = Self {
            connection,
            root,
            positions,
            clicks: false,
            shortcuts: Shortcuts::default(),
        };
        if output.wants_clicks() {
            desktop.connection.xinput_xi_query_version(2, 0)?.reply()?;
        }
        Ok(desktop)
    }

    fn select_clicks(&mut self, active: bool) -> ResultOf<()> {
        let mask = if active {
            XIEventMask::RAW_BUTTON_PRESS
        } else {
            XIEventMask::default()
        };
        self.connection
            .xinput_xi_select_events(
                self.root,
                &[EventMask {
                    deviceid: Device::ALL_MASTER.into(),
                    mask: vec![mask],
                }],
            )?
            .check()?;
        self.clicks = active;
        Ok(())
    }

    fn tick(&mut self, output: &Output) -> ResultOf<()> {
        let clicks = output.clicks();
        if self.clicks != clicks {
            self.select_clicks(clicks)?;
        }
        // Limit batches so rapid wheel events cannot delay a pause or stop.
        for _ in 0..32 {
            let Some(event) = self.connection.poll_for_event()? else {
                break;
            };
            let Event::XinputRawButtonPress(event) = event else {
                continue;
            };
            if !self.clicks {
                continue;
            }
            let code = match event.detail {
                1 => 1,
                2 => 4,
                3 => 2,
                4 => 8,
                5 => 16,
                6 => 32,
                7 => 64,
                _ => continue,
            };
            let p = self.connection.query_pointer(self.root)?.reply()?;
            if p.same_screen {
                output.mouse(p.root_x.into(), p.root_y.into(), code);
            }
        }
        if !output.keys() {
            self.shortcuts = Shortcuts::default();
            return Ok(());
        }
        // No key grabs or key-event subscription. The server exposes current
        // state as one bitmap. Only mapped shortcut positions are consulted.
        let pointer = self.connection.query_pointer(self.root)?;
        let state = self.connection.query_keymap()?;
        let mask = u16::from(pointer.reply()?.mask);
        let state = state.reply()?;
        let mut modifiers = 0;
        for (bit, modifier) in [(0, SHIFT), (2, CTRL), (3, ALT), (6, WIN), (7, ALT)] {
            if mask & (1 << bit) != 0 {
                modifiers |= modifier;
            }
        }
        self.shortcuts.sample(
            modifiers,
            |index, _| {
                self.positions[index]
                    .is_some_and(|key| state.keys[usize::from(key / 8)] & (1 << (key % 8)) != 0)
            },
            |key| output.shortcut(key),
        );
        Ok(())
    }
}

pub(super) fn worker(output: Output, ready: mpsc::Sender<Result<Stop, InputError>>) {
    let mut desktop = match Desktop::open(&output) {
        Ok(desktop) => desktop,
        Err(e) => {
            let _ = ready.send(Err(InputError::Unavailable(e.to_string())));
            return;
        }
    };
    let (stop, rx) = mpsc::channel();
    if ready.send(Ok(Stop(stop))).is_err() {
        return;
    }
    while desktop.tick(&output).is_ok() {
        let delay = Duration::from_millis(if output.clicks() { 6 } else { 12 });
        if !matches!(rx.recv_timeout(delay), Err(mpsc::RecvTimeoutError::Timeout)) {
            break;
        }
    }
}
