use super::*;
use ritsukage_locale::tr;
use x11rb::protocol::{
    randr::{ConnectionExt as _, Rotation},
    xproto::{AtomEnum, ClientMessageEvent, EventMask, MapState},
};

pub fn toggle_topmost_at_pointer() -> Result<bool, String> {
    if portal_session() {
        return Err(tr!(wayland_window_stacking_unsupported).into());
    }
    let (c, screen) = x11rb::connect(None).map_err(|e| e.to_string())?;
    let root = c.setup().roots[screen].root;
    let state = atom(&c, b"_NET_WM_STATE");
    let above = atom(&c, b"_NET_WM_STATE_ABOVE");
    let supported = values(&c, root, atom(&c, b"_NET_SUPPORTED"));
    if !supported.contains(&state) || !supported.contains(&above) {
        return Err(tr!(x11_always_on_top_unsupported).into());
    }
    let pointer = c
        .query_pointer(root)
        .map_err(|e| e.to_string())?
        .reply()
        .map_err(|e| e.to_string())?;
    let clients = values(&c, root, atom(&c, b"_NET_CLIENT_LIST_STACKING"));
    // Reparenting window managers place the application's window inside a
    // frame. Resolve its client even if the pointer is over the title bar.
    let frame = pointer.child;
    let target = clients.into_iter().rev().find(|&window| {
        if frame == 0 || window == 0 {
            return false;
        }
        let mut ancestor = window;
        while ancestor != root && ancestor != 0 {
            if ancestor == frame {
                return true;
            }
            let Some(tree) = c.query_tree(ancestor).ok().and_then(|r| r.reply().ok()) else {
                return false;
            };
            ancestor = tree.parent;
        }
        false
    });
    let Some(window) = target else {
        return Err(tr!(always_on_top_no_window_under_pointer).into());
    };
    let types = values(&c, window, atom(&c, b"_NET_WM_WINDOW_TYPE"));
    if types.contains(&atom(&c, b"_NET_WM_WINDOW_TYPE_DOCK"))
        || types.contains(&atom(&c, b"_NET_WM_WINDOW_TYPE_DESKTOP"))
    {
        return Err(tr!(always_on_top_system_window_restricted).into());
    }
    let is_above = || -> Result<bool, String> {
        let reply = c
            .get_property(false, window, state, AtomEnum::ATOM, 0, 256)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        Ok(reply.value32().is_some_and(|mut v| v.any(|a| a == above)))
    };
    let enabled = !is_above()?;
    let message = ClientMessageEvent::new(32, window, state, [u32::from(enabled), above, 0, 2, 0]);
    c.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        message,
    )
    .map_err(|e| e.to_string())?
    .check()
    .map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + Duration::from_millis(1500);
    while std::time::Instant::now() < deadline {
        if is_above()? == enabled {
            return Ok(enabled);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(tr!(x11_always_on_top_not_applied).into())
}

pub fn monitor_details() -> Result<Vec<MonitorInfo>, CaptureError> {
    if portal_session() {
        return Ok(Vec::new());
    }
    let (connection, screen) = x11rb::connect(None).map_err(error)?;
    let display = &connection.setup().roots[screen];
    let root = display.root;
    let mut result = Vec::new();
    let dpi = property(&connection, root, AtomEnum::RESOURCE_MANAGER.into())
        .and_then(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .find_map(|line| line.strip_prefix("Xft.dpi:")?.trim().parse::<f32>().ok())
        })
        .filter(|v| *v > 0.)
        .unwrap_or(96.);
    let primary = connection
        .randr_get_output_primary(root)
        .ok()
        .and_then(|r| r.reply().ok())
        .map(|r| r.output);
    if let Some(resources) = connection
        .randr_get_screen_resources_current(root)
        .ok()
        .and_then(|r| r.reply().ok())
    {
        for id in resources.outputs {
            let Some(output) = connection
                .randr_get_output_info(id, resources.config_timestamp)
                .ok()
                .and_then(|r| r.reply().ok())
            else {
                continue;
            };
            if output.crtc == 0 {
                continue;
            }
            let Some(crtc) = connection
                .randr_get_crtc_info(output.crtc, resources.config_timestamp)
                .ok()
                .and_then(|r| r.reply().ok())
            else {
                continue;
            };
            if crtc.width == 0 || crtc.height == 0 {
                continue;
            }
            let name = String::from_utf8_lossy(&output.name).into_owned();
            let refresh_hz = resources
                .modes
                .iter()
                .find(|m| m.id == crtc.mode && m.htotal > 0 && m.vtotal > 0)
                .map_or(0., |m| {
                    m.dot_clock as f32 / (f32::from(m.htotal) * f32::from(m.vtotal))
                });
            let rotation_degrees = match crtc.rotation {
                Rotation::ROTATE90 => 90.,
                Rotation::ROTATE180 => 180.,
                Rotation::ROTATE270 => 270.,
                _ => 0.,
            };
            result.push(MonitorInfo {
                id,
                friendly_name: name.clone(),
                name,
                x: crtc.x.into(),
                y: crtc.y.into(),
                width: crtc.width.into(),
                height: crtc.height.into(),
                scale_factor: dpi / 96.,
                rotation_degrees,
                refresh_hz,
                primary: primary == Some(id),
            });
        }
    }
    if result.is_empty() {
        result.push(MonitorInfo {
            id: root,
            name: "X11".into(),
            friendly_name: "X11".into(),
            x: 0,
            y: 0,
            width: display.width_in_pixels.into(),
            height: display.height_in_pixels.into(),
            scale_factor: dpi / 96.,
            rotation_degrees: 0.,
            refresh_hz: 0.,
            primary: true,
        });
    } else if !result.iter().any(|m| m.primary) {
        result[0].primary = true;
    }
    Ok(result)
}

fn atom(c: &RustConnection, name: &[u8]) -> u32 {
    c.intern_atom(true, name)
        .ok()
        .and_then(|r| r.reply().ok())
        .map_or(0, |r| r.atom)
}
fn property(c: &RustConnection, window: u32, key: u32) -> Option<Vec<u8>> {
    if key == 0 {
        return None;
    }
    let data = c
        .get_property(false, window, key, AtomEnum::ANY, 0, 16384)
        .ok()?
        .reply()
        .ok()?;
    (!data.value.is_empty()).then_some(data.value)
}
fn values(c: &RustConnection, window: u32, key: u32) -> Vec<u32> {
    property(c, window, key)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_ne_bytes)
        .collect()
}

pub fn x11_frame_extents(window: u32, pid: u32) -> Option<[u32; 4]> {
    let (c, _) = x11rb::connect(None).ok()?;
    if pid == 0
        || values(&c, window, atom(&c, b"_NET_WM_PID")).first() != Some(&pid)
        || c.get_window_attributes(window)
            .ok()?
            .reply()
            .ok()?
            .map_state
            != MapState::VIEWABLE
    {
        return None;
    }
    let extents = values(&c, window, atom(&c, b"_NET_FRAME_EXTENTS"));
    Some(match extents.as_slice() {
        &[left, right, top, bottom] if extents.iter().all(|&n| n < 4096) => {
            [left, right, top, bottom]
        }
        _ => [0; 4],
    })
}

pub fn window_details() -> Result<Vec<WindowInfo>, CaptureError> {
    if portal_session() {
        return Ok(Vec::new());
    }
    let (c, screen) = x11rb::connect(None).map_err(error)?;
    let root = c.setup().roots[screen].root;
    let mut windows = values(&c, root, atom(&c, b"_NET_CLIENT_LIST_STACKING"));
    if windows.is_empty() {
        windows = values(&c, root, atom(&c, b"_NET_CLIENT_LIST"));
    }
    if windows.is_empty() {
        windows = c
            .query_tree(root)
            .map_err(error)?
            .reply()
            .map_err(error)?
            .children;
    }
    let active = values(&c, root, atom(&c, b"_NET_ACTIVE_WINDOW"))
        .first()
        .copied();
    let name = atom(&c, b"_NET_WM_NAME");
    let pid = atom(&c, b"_NET_WM_PID");
    let state = atom(&c, b"_NET_WM_STATE");
    let max_v = atom(&c, b"_NET_WM_STATE_MAXIMIZED_VERT");
    let max_h = atom(&c, b"_NET_WM_STATE_MAXIMIZED_HORZ");
    Ok(windows
        .into_iter()
        .rev()
        .filter_map(|id| {
            let attrs = c.get_window_attributes(id).ok()?.reply().ok()?;
            let title =
                property(&c, id, name).or_else(|| property(&c, id, AtomEnum::WM_NAME.into()))?;
            let geo = c.get_geometry(id).ok()?.reply().ok()?;
            let pos = c.translate_coordinates(id, root, 0, 0).ok()?.reply().ok()?;
            let flags = values(&c, id, state);
            let class = property(&c, id, AtomEnum::WM_CLASS.into()).unwrap_or_default();
            let app_name = class
                .rsplit(|&b| b == 0)
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            Some(WindowInfo {
                id,
                pid: values(&c, id, pid).first().copied().unwrap_or_default(),
                app_name: String::from_utf8_lossy(app_name).into_owned(),
                title: String::from_utf8_lossy(&title)
                    .trim_end_matches('\0')
                    .to_owned(),
                x: pos.dst_x.into(),
                y: pos.dst_y.into(),
                width: geo.width.into(),
                height: geo.height.into(),
                minimized: attrs.map_state != MapState::VIEWABLE,
                maximized: flags.contains(&max_v) && flags.contains(&max_h),
                focused: active == Some(id),
            })
        })
        .collect())
}
