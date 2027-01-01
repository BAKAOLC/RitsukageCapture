use super::{NativeBinding, ShortcutGesture, Sink};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use async_io::{Async, Timer};
use futures_lite::{future::or, StreamExt};
use ritsukage_locale::tr;
use std::{
    collections::HashMap,
    os::fd::AsFd,
    thread::{self, JoinHandle},
    time::Duration,
};
use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{ConnectionExt, GrabMode, ModMask},
        Event,
    },
};

type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;

pub(super) struct Registration {
    cancel: async_channel::Sender<()>,
    worker: Option<JoinHandle<()>>,
}
impl Drop for Registration {
    fn drop(&mut self) {
        self.cancel.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn register(bindings: Vec<NativeBinding>, sink: Sink) -> Result<Registration, String> {
    let (cancel, stop) = async_channel::bounded(1);
    let worker = thread::Builder::new()
        .name("RitsukageCapture shortcuts".into())
        .spawn(move || {
            let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var("XDG_SESSION_TYPE")
                    .is_ok_and(|s| s.eq_ignore_ascii_case("wayland"));
            let result = async_io::block_on(async {
                if wayland {
                    return portal(&bindings, &sink, &stop).await;
                }
                or(
                    async {
                        let _ = stop.recv().await;
                        Ok(())
                    },
                    x11(&bindings, &sink),
                )
                .await
            });
            if let Err(e) = result {
                sink.send(Err(tr!(global_shortcut_error, e)));
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(Registration {
        cancel,
        worker: Some(worker),
    })
}

async fn portal(
    bindings: &[NativeBinding],
    sink: &Sink,
    stop: &async_channel::Receiver<()>,
) -> ResultOf<()> {
    // The compositor decides whether and how to grant the shortcuts.
    let connect = async {
        let service = GlobalShortcuts::new().await?;
        let session = service.create_session(Default::default()).await?;
        Ok::<_, ashpd::Error>(Some((service, session)))
    };
    let Some((service, session)) = or(
        async {
            let _ = stop.recv().await;
            Ok(None)
        },
        connect,
    )
    .await?
    else {
        return Ok(());
    };
    let listen = async {
        let mut activated = std::pin::pin!(service.receive_activated().await?);
        let list = service
            .list_shortcuts(&session, Default::default())
            .await?
            .response()?;
        let requested: Vec<_> = bindings
            .iter()
            .filter_map(|b| {
                let trigger = portal_trigger(b.gesture)?;
                Some(NewShortcut::new(&b.id, &b.description).preferred_trigger(trigger.as_str()))
            })
            .collect();
        if bindings
            .iter()
            .any(|b| !list.shortcuts().iter().any(|s| s.id() == b.id))
        {
            let granted = service
                .bind_shortcuts(&session, &requested, None, Default::default())
                .await?
                .response()?;
            for b in bindings {
                if !granted.shortcuts().iter().any(|s| s.id() == b.id) {
                    sink.send(Err(tr!(shortcut_permission_denied, b.description)));
                }
            }
        }
        let mut closed = std::pin::pin!(session.receive_closed().await?);
        let dispatch = async {
            while let Some(event) = activated.next().await {
                if let Some(binding) = bindings.iter().find(|b| b.id == event.shortcut_id()) {
                    sink.send(Ok(binding.action));
                }
            }
        };
        or(
            async {
                let _ = closed.next().await;
            },
            dispatch,
        )
        .await;
        Err::<(), Box<dyn std::error::Error>>(tr!(wayland_shortcut_session_ended).into())
    };
    let result = or(
        async {
            let _ = stop.recv().await;
            Ok(())
        },
        listen,
    )
    .await;
    or(
        async {
            let _ = session.close().await;
        },
        async {
            Timer::after(Duration::from_millis(300)).await;
        },
    )
    .await;
    result
}

fn portal_trigger(gesture: ShortcutGesture) -> Option<String> {
    let mut text = String::new();
    for (mask, label) in [(2, "CTRL+"), (1, "ALT+"), (4, "SHIFT+"), (8, "LOGO+")] {
        if gesture.modifiers & mask != 0 {
            text.push_str(label);
        }
    }
    match gesture.key {
        k @ (0x30..=0x39 | 0x41..=0x5a) => text.push((k as u8).to_ascii_lowercase() as char),
        k @ 0x70..=0x87 => text.push_str(&format!("F{}", k - 0x6f)),
        k => text.push_str(crate::keys::xkb(k)?.1),
    }
    Some(text)
}

async fn x11(bindings: &[NativeBinding], sink: &Sink) -> ResultOf<()> {
    // A private connection owns only this process's successful passive grabs.
    // The X server releases them together when the connection is dropped.
    let (conn, screen) = x11rb::connect(None)?;
    let setup = conn.setup();
    let root = setup.roots[screen].root;
    let min = setup.min_keycode;
    let mapping = conn
        .get_keyboard_mapping(min, setup.max_keycode - min + 1)?
        .reply()?;
    let keycode = |sym: u32| {
        mapping
            .keysyms
            .chunks(mapping.keysyms_per_keycode as usize)
            .position(|symbols| symbols.contains(&sym))
            .map(|i| min + i as u8)
    };
    let modifiers = conn.get_modifier_mapping()?.reply()?;
    let mut locks = vec![0u16, u16::from(ModMask::LOCK)];
    // Num Lock and Scroll Lock may be assigned to different modifier slots.
    for sym in [0xff7f, 0xff14] {
        let Some(key) = keycode(sym) else {
            continue;
        };
        let Some(bit) = modifiers
            .keycodes
            .chunks(usize::from(modifiers.keycodes_per_modifier()).max(1))
            .position(|codes| codes.contains(&key))
        else {
            continue;
        };
        if !locks.contains(&(1 << bit)) {
            for i in 0..locks.len() {
                locks.push(locks[i] | (1 << bit));
            }
        }
    }
    let mut actions = HashMap::new();
    for binding in bindings {
        let symbol = match binding.gesture.key {
            k @ (0x30..=0x39 | 0x41..=0x5a) => u32::from((k as u8).to_ascii_lowercase()),
            k @ 0x70..=0x87 => 0xffbe + (k - 0x70),
            k => crate::keys::xkb(k).map_or(0, |s| s.0),
        };
        let Some(code) = keycode(symbol).filter(|_| symbol != 0) else {
            sink.send(Err(tr!(
                shortcut_key_unavailable_in_layout,
                binding.description
            )));
            continue;
        };
        let m = binding.gesture.modifiers as u16;
        let mask = ((m & 1) << 3) | ((m & 2) << 1) | ((m & 4) >> 2) | ((m & 8) << 3);
        let mut grabbed = Vec::new();
        for lock in &locks {
            let combination = mask | *lock;
            let cookie = conn.grab_key(
                false,
                root,
                ModMask::from(combination),
                code,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )?;
            if cookie.check().is_err() {
                for previous in grabbed.drain(..) {
                    conn.ungrab_key(code, root, ModMask::from(previous))?
                        .check()?;
                }
                sink.send(Err(tr!(
                    shortcut_in_use_or_unavailable,
                    binding.description
                )));
                break;
            }
            grabbed.push(combination);
        }
        for combination in grabbed {
            actions.insert((code, combination), binding.action);
        }
    }
    if actions.is_empty() {
        return Ok(());
    }
    let fd = Async::new_nonblocking(conn.stream().as_fd().try_clone_to_owned()?)?;
    let mut released = None;
    loop {
        while let Some(event) = conn.poll_for_event()? {
            match event {
                Event::KeyRelease(e) => released = Some((e.detail, e.time)),
                Event::KeyPress(e) => {
                    // Core X11 encodes repeat as release/press at the same time.
                    if released.take() == Some((e.detail, e.time)) {
                        continue;
                    }
                    if let Some(action) = actions.get(&(e.detail, u16::from(e.state) & 0xff)) {
                        sink.send(Ok(*action));
                    }
                }
                _ => {}
            }
        }
        fd.readable().await?;
    }
}
