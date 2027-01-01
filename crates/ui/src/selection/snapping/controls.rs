use super::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win32;
use std::sync::{mpsc, Arc, Mutex};

#[derive(Clone, Copy, PartialEq)]
struct Hit {
    handle: u32,
    pid: u32,
    point: Pos2,
    #[cfg(windows)]
    area: Rect,
}

struct Worker {
    latest: Arc<Mutex<Option<Hit>>>,
    wake: mpsc::SyncSender<()>,
    replies: mpsc::Receiver<(Hit, Vec<[i32; 4]>)>,
}

impl Worker {
    fn start(ctx: &Context, _windows: &[Window]) -> std::io::Result<Self> {
        #[cfg(target_os = "linux")]
        let windows = _windows.to_vec();
        let (wake, next) = mpsc::sync_channel(1);
        let (send, replies) = mpsc::channel();
        let latest = Arc::new(Mutex::new(None::<Hit>));
        let pending = latest.clone();
        let ctx = ctx.clone();
        // Accessibility providers can take hundreds of milliseconds to answer.
        // Only query the most recent point and never wait on the UI thread.
        std::thread::Builder::new()
            .name("selection-accessibility".into())
            .spawn(move || {
                #[cfg(windows)]
                let locator = win32::Locator::new();
                #[cfg(target_os = "linux")]
                let mut locator = linux::Locator::new(windows);
                while next.recv().is_ok() {
                    let Some(hit) = *pending.lock().unwrap() else {
                        continue;
                    };
                    #[cfg(any(windows, target_os = "linux"))]
                    let rects = locator.controls_at(hit, || *pending.lock().unwrap() != Some(hit));
                    #[cfg(target_os = "macos")]
                    let rects = desktop::controls_at(hit.pid, hit.point.x, hit.point.y);
                    if *pending.lock().unwrap() != Some(hit) {
                        continue;
                    }
                    if send.send((hit, rects)).is_err() {
                        break;
                    }
                    ctx.request_repaint_of(ViewportId::ROOT);
                }
            })?;
        Ok(Self {
            latest,
            wake,
            replies,
        })
    }
}

#[derive(Default)]
pub(in crate::selection) struct ControlProbe {
    worker: Option<Worker>,
    requested: Option<Hit>,
    hits: Vec<Rect>,
    level: Option<usize>,
    pub(in crate::selection) pressed: Option<Rect>,
}

impl Selection {
    #[cfg(target_os = "macos")]
    pub(in crate::selection) fn toggle_controls(&mut self, enable: bool) {
        if !self.screen || self.windows.is_empty() {
            return;
        }
        self.snap = true;
        self.controls = enable && desktop::controls_access(true);
        self.status = if enable && !self.controls {
            tr!(capture_accessibility_permission_hint)
        } else if self.controls {
            tr!(detect_controls)
        } else {
            tr!(detect_windows)
        }
        .into();
        if !self.controls {
            self.ax = ControlProbe::default();
        }
    }

    fn control_hit(&self, window: &Window, p: Pos2) -> Hit {
        let map = RectTransform::from_to(self.clip, self.bounds);
        // Map the sampled pixel's centre, so the final pixel of a scaled
        // control still belongs to it even on a negative-origin display.
        let centre = map.transform_pos(p + Vec2::splat(0.5));
        Hit {
            handle: window.handle,
            pid: window.pid,
            point: if cfg!(target_os = "macos") {
                centre
            } else {
                centre.floor()
            },
            #[cfg(windows)]
            area: map.transform_rect(window.area).round(),
        }
    }

    pub(in crate::selection) fn update_controls(&mut self, ctx: &Context, p: Pos2) {
        if self.drag.is_some() {
            return;
        }
        let measuring = self.capture.guide_measurements && self.auxiliary(ctx);
        let enabled = self.controls
            && !self.pick_window
            && (measuring || (self.snap && self.selected.is_none() && !self.outline.active()));
        let target = if enabled { self.window_at(p) } else { None };
        let Some(window) = target else {
            if self.ax.requested.take().is_some() {
                self.ax.hits.clear();
                self.ax.level = None;
                if let Some(worker) = &self.ax.worker {
                    *worker.latest.lock().unwrap() = None;
                }
            }
            return;
        };
        let hit = self.control_hit(window, p);
        let area = window.area;
        let probe = &mut self.ax;
        let worker = match &mut probe.worker {
            Some(worker) => worker,
            None => match Worker::start(ctx, &self.windows) {
                Ok(worker) => probe.worker.insert(worker),
                Err(e) => {
                    self.controls = false;
                    self.status = e.to_string();
                    return;
                }
            },
        };
        if probe.requested != Some(hit) {
            // Preserve the resolved path while the cursor is still in its
            // leaf. A fresh query can refine it without flashing the window.
            let same_leaf = probe
                .requested
                .is_some_and(|old| old.handle == hit.handle && old.pid == hit.pid)
                && probe
                    .hits
                    .first()
                    .is_some_and(|leaf| *leaf != area && contains_pixel(*leaf, p));
            if !same_leaf {
                probe.hits.clear();
                probe.level = None;
            }
            probe.requested = Some(hit);
            *worker.latest.lock().unwrap() = Some(hit);
            let _ = worker.wake.try_send(());
        }
        for (_, rows) in worker.replies.try_iter().filter(|(query, _)| *query == hit) {
            let map = RectTransform::from_to(self.bounds, self.clip);
            let hits = hierarchy(rows, map, area, p);
            probe.level = probe.level.and_then(|level| {
                let previous = probe.hits.get(level)?;
                hits.iter().position(|rect| rect == previous)
            });
            probe.hits = hits;
        }
    }

    pub(in crate::selection) fn control_at(&self, window: &Window, p: Pos2) -> Option<Rect> {
        if self.ax.requested != Some(self.control_hit(window, p)) {
            return None;
        }
        self.ax.hits.get(self.ax.level.unwrap_or(0)).copied()
    }

    #[cfg(windows)]
    pub(super) fn quick_control(&self, p: Pos2) -> Option<Rect> {
        let window = self.window_at(p)?;
        if let Some(area) = self.control_at(window, p) {
            return Some(area);
        }
        let map = RectTransform::from_to(self.bounds, self.clip);
        let rows = win32::quick_hits(self.control_hit(window, p));
        hierarchy(rows, map, window.area, p).first().copied()
    }

    pub(super) fn cycle_control(&mut self, p: Pos2, delta: f32) {
        let Some(window) = self.window_at(p) else {
            return;
        };
        let hit = self.control_hit(window, p);
        if self.ax.requested != Some(hit) {
            return;
        }
        #[cfg(windows)]
        if self.ax.hits.is_empty() {
            let map = RectTransform::from_to(self.bounds, self.clip);
            self.ax.hits = hierarchy(win32::quick_hits(hit), map, window.area, p);
        }
        if self.ax.hits.is_empty() {
            return;
        }
        let index = self.ax.level.unwrap_or(0);
        self.ax.level = Some(if delta > 0. {
            (index + 1).min(self.ax.hits.len() - 1)
        } else {
            index.saturating_sub(1)
        });
    }
}

fn hierarchy(rows: Vec<[i32; 4]>, map: RectTransform, area: Rect, p: Pos2) -> Vec<Rect> {
    let mut hits = Vec::with_capacity(rows.len() + 1);
    hits.push(area);
    hits.extend(rows.into_iter().filter_map(|[x, y, w, h]| {
        let desktop = Rect::from_min_size(pos2(x as f32, y as f32), vec2(w as f32, h as f32));
        let rect = map.transform_rect(desktop).round().intersect(area);
        contains_pixel(rect, p).then_some(rect)
    }));
    // Native and accessibility providers can report intersecting siblings.
    // Keep the smallest real control and only its actual enclosing bounds.
    hits.sort_by(|a, b| a.area().total_cmp(&b.area()));
    let mut inner = None;
    hits.retain(|&rect| {
        if inner.is_some_and(|child| child == rect || !rect.contains_rect(child)) {
            return false;
        }
        inner = Some(rect);
        true
    });
    hits
}

#[cfg(test)]
#[test]
fn overlapping_controls_do_not_create_a_fictitious_child() {
    let desktop = Rect::from_min_size(pos2(-120., -40.), vec2(120., 80.));
    let frame = Rect::from_min_size(Pos2::ZERO, vec2(180., 120.));
    let map = RectTransform::from_to(desktop, frame);
    let rows = vec![
        [-110, -24, 40, 20],
        [-90, -36, 10, 40],
        [-116, -40, 54, 60],
        [-90, -36, 10, 40],
    ];
    assert_eq!(
        hierarchy(rows, map, frame, pos2(54., 45.)),
        [
            Rect::from_min_max(pos2(45., 6.), pos2(60., 66.)),
            Rect::from_min_max(pos2(6., 0.), pos2(87., 90.)),
            frame
        ]
    );
}
