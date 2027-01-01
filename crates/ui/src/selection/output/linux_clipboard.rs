use super::*;
use std::{collections::HashMap, fmt::Write as _, os::unix::ffi::OsStrExt};
use x11rb::{
    connection::{Connection, RequestConnection},
    protocol::{
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{
            Atom, AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux,
            EventMask, KeyButMask, PropMode, Property, SelectionNotifyEvent, Window, WindowClass,
            KEY_PRESS_EVENT, KEY_RELEASE_EVENT, SELECTION_NOTIFY_EVENT,
        },
        xtest::ConnectionExt as _,
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE,
};

type XResult<T> = Result<T, Box<dyn std::error::Error>>;

fn atom(conn: &RustConnection, name: &str) -> XResult<Atom> {
    Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn file_uri(path: &Path) -> Vec<u8> {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri.push_str("\r\n");
    uri.into_bytes()
}

fn preview(path: &Path, image: &RgbaImage) -> XResult<Vec<u8>> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Ok(std::fs::read(path)?);
    }
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png).write_image(
        image,
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(png)
}

fn publish_wayland(path: &Path, image: Option<&RgbaImage>) -> XResult<()> {
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
    let content = if let Some(image) = image {
        MimeSource {
            source: Source::Bytes(preview(path, image)?.into_boxed_slice()),
            mime_type: MimeType::Specific("image/png".into()),
        }
    } else {
        MimeSource {
            source: Source::Bytes(path.as_os_str().as_bytes().into()),
            mime_type: MimeType::Text,
        }
    };
    let uri = MimeSource {
        source: Source::Bytes(file_uri(path).into_boxed_slice()),
        mime_type: MimeType::Specific("text/uri-list".into()),
    };
    Options::new().copy_multi(vec![content, uri])?;
    Ok(())
}

// A single owner must advertise both the raster and file URI. Compositors
// without a data-control protocol can still accept XWayland selections.
pub fn publish(path: &Path, image: Option<&RgbaImage>) -> Result<(), String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        match publish_wayland(path, image) {
            Ok(()) => return Ok(()),
            Err(e) if std::env::var_os("DISPLAY").is_none() => return Err(e.to_string()),
            Err(_) => {}
        }
    }
    start_owner(path, image).map_err(|e| e.to_string())
}

fn start_owner(path: &Path, image: Option<&RgbaImage>) -> XResult<()> {
    let (conn, index) = x11rb::connect(None)?;
    let window = conn.generate_id()?;
    let root = conn.setup().roots[index].root;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )?
    .check()?;
    let clipboard = atom(&conn, "CLIPBOARD")?;
    let targets = atom(&conn, "TARGETS")?;
    let incr = atom(&conn, "INCR")?;
    let mut data = Vec::new();
    if let Some(image) = image {
        data.push((atom(&conn, "image/png")?, preview(path, image)?));
    } else {
        for name in ["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"] {
            data.push((atom(&conn, name)?, path.as_os_str().as_bytes().to_vec()));
        }
    }
    data.push((atom(&conn, "text/uri-list")?, file_uri(path)));
    conn.set_selection_owner(window, clipboard, CURRENT_TIME)?
        .check()?;
    if conn.get_selection_owner(clipboard)?.reply()?.owner != window {
        return Err(tr!(capture_clipboard_ownership_failed).into());
    }
    std::thread::spawn(move || {
        let _ = serve(conn, targets, incr, &data);
    });
    Ok(())
}

fn serve(conn: RustConnection, targets: Atom, incr: Atom, data: &[(Atom, Vec<u8>)]) -> XResult<()> {
    let types: Vec<Atom> = std::iter::once(targets)
        .chain(data.iter().map(|(t, _)| *t))
        .collect();
    let chunk = (conn.maximum_request_bytes() - 64).min(1024 * 1024);
    let mut transfers: HashMap<(Window, Atom), (Atom, &[u8])> = HashMap::new();
    loop {
        match conn.wait_for_event()? {
            Event::SelectionClear(_) => return Ok(()),
            Event::SelectionRequest(req) => {
                let mut property = if req.property == NONE {
                    req.target
                } else {
                    req.property
                };
                if req.target == targets {
                    conn.change_property32(
                        PropMode::REPLACE,
                        req.requestor,
                        property,
                        AtomEnum::ATOM,
                        &types,
                    )?;
                } else if let Some((t, payload)) = data.iter().find(|(t, _)| *t == req.target) {
                    if payload.len() <= chunk {
                        conn.change_property8(
                            PropMode::REPLACE,
                            req.requestor,
                            property,
                            *t,
                            payload,
                        )?;
                    } else {
                        // ICCCM INCR starts with the byte count. Each property
                        // deletion asks for another chunk, ending with zero bytes.
                        conn.change_window_attributes(
                            req.requestor,
                            &ChangeWindowAttributesAux::new().event_mask(
                                EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY,
                            ),
                        )?;
                        conn.change_property32(
                            PropMode::REPLACE,
                            req.requestor,
                            property,
                            incr,
                            &[payload.len() as u32],
                        )?;
                        transfers.insert((req.requestor, property), (*t, payload.as_slice()));
                    }
                } else {
                    property = NONE;
                }
                conn.send_event(
                    false,
                    req.requestor,
                    EventMask::NO_EVENT,
                    SelectionNotifyEvent {
                        response_type: SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: req.time,
                        requestor: req.requestor,
                        selection: req.selection,
                        target: req.target,
                        property,
                    },
                )?;
            }
            Event::PropertyNotify(event) if event.state == Property::DELETE => {
                let key = (event.window, event.atom);
                if let Some((kind, remaining)) = transfers.remove(&key) {
                    let (bytes, rest) = remaining.split_at(chunk.min(remaining.len()));
                    conn.change_property8(PropMode::REPLACE, key.0, key.1, kind, bytes)?;
                    if !bytes.is_empty() {
                        transfers.insert(key, (kind, rest));
                    }
                }
            }
            Event::DestroyNotify(event) => {
                transfers.retain(|(window, _), _| *window != event.window)
            }
            _ => continue,
        }
        conn.flush()?;
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Focus {
    window: Window,
    focused: Window,
    pid: u32,
}

fn property(conn: &RustConnection, window: Window, name: &str) -> XResult<u32> {
    let data = conn
        .get_property(false, window, atom(conn, name)?, AtomEnum::ANY, 0, 1)?
        .reply()?;
    data.value32()
        .and_then(|mut values| values.next())
        .ok_or_else(|| "No window property".into())
}

fn input(conn: &RustConnection, root: Window) -> XResult<Focus> {
    let window = property(conn, root, "_NET_ACTIVE_WINDOW")?;
    let focused = conn.get_input_focus()?.reply()?.focus;
    let pid = property(conn, window, "_NET_WM_PID")?;
    Ok(Focus {
        window,
        focused,
        pid,
    })
}

use crate::selection::snapping::atspi::{self, Accessible};

async fn focused_input(pid: u32) -> Option<Accessible> {
    let bus = atspi::connect(Duration::from_millis(120)).await?;
    let mut focus = None;
    for (app, path) in atspi::applications(&bus, pid).await? {
        // Collection.GetMatches takes a signed state bitset. Require FOCUSED
        // (state 12), ignore all other attributes, roles and interfaces.
        let rule = (
            vec![1_i32 << 12, 0],
            1_i32,
            HashMap::<String, String>::new(),
            3_i32,
            vec![0_i32; 4],
            3_i32,
            Vec::<String>::new(),
            3_i32,
            false,
        );
        let mut matches: Vec<Accessible> = bus
            .call_method(
                Some(app.as_str()),
                path.as_str(),
                Some("org.a11y.atspi.Collection"),
                "GetMatches",
                &(rule, 1_u32, 2_i32, true),
            )
            .await
            .ok()?
            .body()
            .deserialize()
            .ok()?;
        if matches.len() > 1 || (!matches.is_empty() && focus.is_some()) {
            return None;
        }
        if let Some(found) = matches.pop() {
            focus = Some(found);
        }
    }
    focus
}

#[derive(Clone)]
pub struct TargetFocus {
    window: Focus,
    element: Accessible,
}

pub fn focus() -> Option<TargetFocus> {
    if desktop::portal_session() {
        return None;
    }
    let (conn, index) = x11rb::connect(None).ok()?;
    let root = conn.setup().roots[index].root;
    let window = input(&conn, root).ok()?;
    if window.pid == 0 || window.pid == std::process::id() || window.focused <= 1 {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(pollster::block_on(focused_input(window.pid)));
    });
    let element = rx.recv_timeout(Duration::from_millis(300)).ok()??;
    (window == input(&conn, root).ok()?).then_some(TargetFocus { window, element })
}

pub fn paste(ctx: &Context) {
    let target = ctx
        .data_mut(|d| {
            d.remove_temp::<Option<TargetFocus>>(egui::Id::unique("screenshot-paste-focus"))
        })
        .flatten();
    let Some(target) = target else {
        return;
    };
    let Ok((conn, index)) = x11rb::connect(None) else {
        return;
    };
    let root = conn.setup().roots[index].root;
    let Ok(clipboard) = atom(&conn, "CLIPBOARD") else {
        return;
    };
    let Some(owner) = conn
        .get_selection_owner(clipboard)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
    else {
        return;
    };
    if owner.owner == NONE {
        return;
    }
    std::thread::spawn(move || {
        let _ = paste_when_ready(conn, root, clipboard, owner.owner, target);
    });
}

fn paste_when_ready(
    conn: RustConnection,
    root: Window,
    clipboard: Atom,
    owner: Window,
    target: TargetFocus,
) -> XResult<()> {
    conn.xtest_get_version(2, 2)?.reply()?;
    conn.xfixes_query_version(1, 0)?.reply()?;
    conn.xfixes_select_selection_input(
        root,
        clipboard,
        SelectionEventMask::SET_SELECTION_OWNER | SelectionEventMask::SELECTION_WINDOW_DESTROY,
    )?
    .check()?;
    let first = conn.setup().min_keycode;
    let keys = conn
        .get_keyboard_mapping(first, conn.setup().max_keycode - first + 1)?
        .reply()?;
    let keycode = |sym| {
        keys.keysyms
            .chunks(keys.keysyms_per_keycode as usize)
            .position(|group| group.first() == Some(&sym))
            .map(|i| first + i as u8)
    };
    let (Some(ctrl), Some(v)) = (keycode(0xffe3), keycode(0x76)) else {
        return Ok(());
    };
    let modifiers =
        u16::from(KeyButMask::SHIFT | KeyButMask::CONTROL | KeyButMask::MOD1 | KeyButMask::MOD4);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(15));
        if conn.get_selection_owner(clipboard)?.reply()?.owner != owner {
            return Ok(());
        }
        while let Some(event) = conn.poll_for_event()? {
            if matches!(event, Event::XfixesSelectionNotify(_)) {
                return Ok(());
            }
        }
        let Ok(active) = input(&conn, root) else {
            continue;
        };
        if active.pid == std::process::id() {
            continue;
        }
        if active != target.window {
            return Ok(());
        }
        if u16::from(conn.query_pointer(root)?.reply()?.mask) & modifiers != 0 {
            continue;
        }
        if pollster::block_on(focused_input(active.pid)).as_ref() != Some(&target.element)
            || input(&conn, root)? != target.window
            || conn.get_selection_owner(clipboard)?.reply()?.owner != owner
            || u16::from(conn.query_pointer(root)?.reply()?.mask) & modifiers != 0
        {
            return Ok(());
        }
        while let Some(event) = conn.poll_for_event()? {
            if matches!(event, Event::XfixesSelectionNotify(_)) {
                return Ok(());
            }
        }
        for (kind, key) in [
            (KEY_PRESS_EVENT, ctrl),
            (KEY_PRESS_EVENT, v),
            (KEY_RELEASE_EVENT, v),
            (KEY_RELEASE_EVENT, ctrl),
        ] {
            conn.xtest_fake_input(kind, key, CURRENT_TIME, root, 0, 0, 0)?;
        }
        conn.flush()?;
        break;
    }
    Ok(())
}
