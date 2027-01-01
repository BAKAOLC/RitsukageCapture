use super::{
    contains_pixel, desktop, pos2, vec2, Duration, Hit, Instant, Rect, RectTransform, Window,
};
use crate::selection::snapping::atspi::{self, Accessible};
use std::collections::HashSet;
use zbus::{
    proxy::{Builder, CacheProperties},
    Connection, Proxy,
};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const SCREEN: u32 = 0;
const SHOWING: u32 = 1 << 25;
const VISIBLE: u32 = 1 << 30;

pub(super) struct Locator {
    bus: Option<Connection>,
    windows: Vec<Window>,
    current: Option<(u32, Option<Frame>)>,
}

struct Frame {
    root: Accessible,
    map: RectTransform,
}

impl Locator {
    pub(super) fn new(windows: Vec<Window>) -> Self {
        Self {
            bus: pollster::block_on(atspi::connect(Duration::from_millis(40))),
            windows,
            current: None,
        }
    }

    pub(super) fn controls_at(&mut self, hit: Hit, cancelled: impl Fn() -> bool) -> Vec<[i32; 4]> {
        let Some(bus) = &self.bus else {
            return Vec::new();
        };
        let started = Instant::now();
        let expired = || started.elapsed() >= Duration::from_millis(250) || cancelled();
        if self.current.as_ref().map(|(id, _)| *id) != Some(hit.handle) {
            let Some(window) = self.windows.iter().find(|w| w.handle == hit.handle) else {
                return Vec::new();
            };
            let frame = pollster::block_on(find_frame(bus, window, &expired));
            if frame.is_none() && expired() {
                return Vec::new();
            }
            self.current = Some((hit.handle, frame));
        }
        let Some((_, Some(frame))) = &self.current else {
            return Vec::new();
        };
        pollster::block_on(frame.controls(bus, hit, expired)).unwrap_or_default()
    }
}

async fn proxy<'a>(
    bus: &Connection,
    node: &'a Accessible,
    interface: &'static str,
) -> Option<Proxy<'a>> {
    Builder::<Proxy>::new(bus)
        .destination(node.0.as_str())
        .path(node.1.as_str())
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()
}

async fn visible_rect(bus: &Connection, node: &Accessible) -> Option<Rect> {
    let states: Vec<u32> = proxy(bus, node, ACCESSIBLE)
        .await?
        .call("GetState", &())
        .await
        .ok()?;
    if *states.first()? & (SHOWING | VISIBLE) != (SHOWING | VISIBLE) {
        return None;
    }
    let (x, y, w, h): (i32, i32, i32, i32) = proxy(bus, node, COMPONENT)
        .await?
        .call("GetExtents", &(SCREEN,))
        .await
        .ok()?;
    (w > 0 && h > 0)
        .then(|| Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32)))
}

async fn find_frame(
    bus: &Connection,
    window: &Window,
    expired: &impl Fn() -> bool,
) -> Option<Frame> {
    let [left, right, top, bottom] = desktop::x11_frame_extents(window.handle, window.pid)?;
    let mut result = None;
    for app in atspi::applications(bus, window.pid).await? {
        if expired() {
            return None;
        }
        let frames: Vec<Accessible> = proxy(bus, &app, ACCESSIBLE)
            .await?
            .call("GetChildren", &())
            .await
            .ok()?;
        for root in frames {
            if expired() {
                return None;
            }
            let Some(frame) = proxy(bus, &root, ACCESSIBLE).await else {
                continue;
            };
            if frame.get_property::<String>("Name").await.ok().as_deref()
                != Some(window.title.as_str())
            {
                continue;
            }
            let Some(area) = visible_rect(bus, &root).await else {
                continue;
            };
            // Two equally titled frames in one process cannot be identified safely.
            if result.is_some() {
                return None;
            }
            let client = Rect::from_min_size(window.origin, window.size);
            let outer = Rect::from_min_max(
                client.min - vec2(left as f32, top as f32),
                client.max + vec2(right as f32, bottom as f32),
            );
            let error = |bounds: Rect| (bounds.aspect_ratio() / area.aspect_ratio() - 1.).abs();
            let bounds = if error(outer) < error(client) {
                outer
            } else {
                client
            };
            drop(frame);
            result = Some(Frame {
                root,
                map: RectTransform::from_to(area, bounds),
            });
        }
    }
    result
}

impl Frame {
    async fn controls(
        &self,
        bus: &Connection,
        hit: Hit,
        expired: impl Fn() -> bool,
    ) -> Option<Vec<[i32; 4]>> {
        let point = self.map.inverse().transform_pos(hit.point);
        let args = (point.x.floor() as i32, point.y.floor() as i32, SCREEN);
        let mut node = self.root.clone();
        let mut seen = HashSet::new();
        for _ in 0..64 {
            if expired() {
                return None;
            }
            seen.insert(node.clone());
            let component = proxy(bus, &node, COMPONENT).await?;
            let Ok(next): Result<Accessible, _> =
                component.call("GetAccessibleAtPoint", &args).await
            else {
                break;
            };
            if next.0.is_empty()
                || next.1.as_str() == "/org/a11y/atspi/null"
                || seen.contains(&next)
            {
                break;
            }
            drop(component);
            node = next;
        }
        // Some providers jump straight to the deepest leaf. Walk parents back to
        // the matched frame to recover intermediate selection levels.
        let mut rows = Vec::new();
        seen.clear();
        for _ in 0..64 {
            if node == self.root {
                return Some(rows);
            }
            if expired() || !seen.insert(node.clone()) {
                return None;
            }
            if let Some(area) = visible_rect(bus, &node).await {
                let rect = self.map.transform_rect(area).intersect(*self.map.to());
                let bounds = Rect::from_min_max(rect.min.floor(), rect.max.ceil());
                if contains_pixel(bounds, hit.point) {
                    rows.push([
                        bounds.left() as i32,
                        bounds.top() as i32,
                        bounds.width() as i32,
                        bounds.height() as i32,
                    ]);
                }
            }
            let parent: Accessible = proxy(bus, &node, ACCESSIBLE)
                .await?
                .get_property("Parent")
                .await
                .ok()?;
            node = parent;
        }
        None
    }
}
