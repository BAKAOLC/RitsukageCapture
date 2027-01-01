//! Store coordinates in signed desktop pixels or relative to the recorded
//! window. The frozen image can have a different scale on a later capture.
use super::*;
use shape::{Form, Outline};
use std::cell::OnceCell;

pub(super) fn region_list() -> egui::Id {
    egui::Id::unique("selection-history")
}

type Area = [i32; 4];
type Point = [f32; 2];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum RecentRegion {
    // Earlier versions stored only the four desktop coordinates.
    Rect(Area),
    Detailed(Box<Details>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Details {
    bounds: Area,
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<WindowKey>,
    shape: SavedShape,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    edits: Vec<(bool, Vec<Point>)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum SavedShape {
    Rect,
    Oval([Point; 2]),
    Freehand(Vec<Point>),
    Polygon { points: Vec<Point>, radius: u32 },
    Windows(Vec<(WindowKey, Area)>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct WindowKey {
    // Native handles and process IDs can be reused after a restart.
    #[serde(skip)]
    live: Option<(u32, u32)>,
    app: String,
    title: String,
}

#[derive(Default)]
struct Catalog(OnceCell<Vec<desktop::WindowInfo>>);

impl Catalog {
    // Resolve executable names only for window-dependent history entries,
    // never while opening or drawing the ordinary screen selector.
    fn windows(&self) -> impl Iterator<Item = &desktop::WindowInfo> {
        self.0
            .get_or_init(|| desktop::window_details().unwrap_or_default())
            .iter()
            .filter(|w| !w.minimized && w.pid != std::process::id())
    }

    fn key(&self, id: u32, pid: Option<u32>) -> Option<WindowKey> {
        let w = self
            .windows()
            .find(|w| w.id == id && pid.is_none_or(|p| p == w.pid))?;
        Some(WindowKey {
            live: Some((w.id, w.pid)),
            app: w.app_name.clone(),
            title: w.title.clone(),
        })
    }

    fn resolve(&self, key: &WindowKey) -> Option<(u32, u32)> {
        let mut matches = self.windows().filter(|w| match key.live {
            Some((id, pid)) => id == w.id && pid == w.pid,
            None => {
                !key.app.is_empty()
                    && !key.title.is_empty()
                    && key.app == w.app_name
                    && key.title == w.title
            }
        });
        let window = matches.next()?;
        matches.next().is_none().then_some((window.id, window.pid))
    }
}

impl RecentRegion {
    fn from_selection(selection: &Selection) -> Option<Self> {
        let area = selection.selected?;
        if selection.history_image.is_some() {
            return None;
        }
        let catalog = Catalog::default();
        let (bounds, window) = if selection.screen {
            let map = RectTransform::from_to(selection.clip, selection.bounds);
            let bounds = map.transform_rect(area).round();
            if !selection.outline.complete() {
                return bounds.is_positive().then(|| Self::Rect(region(bounds)));
            }
            (bounds, None)
        } else {
            let window = catalog.key(selection.source.window?, None)?;
            let [x, y, ..] = selection.source.region.unwrap_or_default();
            (area.translate(vec2(x as f32, y as f32)), Some(window))
        };
        if !bounds.is_positive() {
            return None;
        }
        let outline = &selection.outline;
        // The user may have resized or moved a completed shape. Store its
        // transformed outline, not the coordinates from the initial drag.
        let source = outline.source.unwrap_or(area);
        let map = RectTransform::from_to(source, bounds);
        let points = || {
            outline
                .path
                .iter()
                .map(|p| Point::from(map.transform_pos(*p)))
                .collect()
        };
        let shape = match outline.form {
            Form::Rect => SavedShape::Rect,
            Form::Freehand => SavedShape::Freehand(points()),
            Form::Polygon => SavedShape::Polygon {
                points: points(),
                radius: outline
                    .corner_radius
                    .unwrap_or(selection.capture.polygon_corner_radius),
            },
            Form::Oval => {
                let oval = if outline.path.len() == 2 {
                    Rect::from_points(&outline.path)
                } else {
                    source
                };
                let oval = map.transform_rect(oval);
                SavedShape::Oval([oval.min.into(), oval.max.into()])
            }
            Form::Windows => {
                let mut parts = Vec::with_capacity(outline.windows.len());
                for &(id, rect) in &outline.windows {
                    let old = selection.windows.iter().find(|w| w.handle == id)?;
                    let key = catalog.key(id, Some(old.pid))?;
                    let piece = map
                        .transform_rect(rect)
                        .translate(-old.origin.to_vec2())
                        .round();
                    parts.push((key, region(piece)));
                }
                SavedShape::Windows(parts)
            }
        };
        Some(Self::Detailed(Box::new(Details {
            bounds: region(bounds),
            window,
            shape,
            edits: outline
                .edits
                .iter()
                .map(|(subtract, path)| {
                    (
                        *subtract,
                        path.iter().map(|p| map.transform_pos(*p).into()).collect(),
                    )
                })
                .collect(),
        })))
    }

    fn window(&self) -> Option<&WindowKey> {
        match self {
            Self::Rect(_) => None,
            Self::Detailed(entry) => entry.window.as_ref(),
        }
    }

    fn resolve(&self, selection: &Selection, catalog: &Catalog) -> Option<(Rect, Outline)> {
        let map = RectTransform::from_to(
            if selection.screen {
                selection.bounds
            } else {
                selection.clip
            },
            selection.clip,
        );
        let convert = |rect| map.transform_rect(rect).round().intersect(selection.clip);
        let (bounds, shape) = match self {
            Self::Rect(area) => (*area, &SavedShape::Rect),
            Self::Detailed(entry) => (entry.bounds, &entry.shape),
        };
        let original = map.transform_rect(to_rect(bounds)).round();
        let mut area = original.intersect(selection.clip);
        let mut outline = Outline::default();
        let path = |points: &[Point]| {
            points
                .iter()
                .map(|&p| map.transform_pos(p.into()))
                .collect()
        };
        outline.form = match shape {
            SavedShape::Rect => return area.is_positive().then_some((area, outline)),
            SavedShape::Freehand(points) if points.len() >= 3 => {
                outline.path = path(points);
                Form::Freehand
            }
            SavedShape::Polygon { points, radius } if points.len() >= 3 => {
                outline.path = path(points);
                outline.corner_radius = Some(*radius);
                Form::Polygon
            }
            SavedShape::Oval(points) => {
                outline.path = path(points);
                Form::Oval
            }
            SavedShape::Windows(parts) => {
                area = Rect::NOTHING;
                let mut handles = std::collections::HashSet::new();
                for (key, piece) in parts {
                    let (id, pid) = catalog.resolve(key)?;
                    if !handles.insert(id) {
                        return None;
                    }
                    let current = selection
                        .windows
                        .iter()
                        .find(|w| w.handle == id && w.pid == pid)?;
                    let rect = convert(to_rect(*piece).translate(current.origin.to_vec2()))
                        .intersect(current.area);
                    if rect.is_positive() {
                        outline.windows.push((id, rect));
                        area = area.union(rect);
                    }
                }
                Form::Windows
            }
            _ => return None,
        };
        if let Self::Detailed(entry) = self {
            outline.edits = entry
                .edits
                .iter()
                .map(|(subtract, points)| (*subtract, path(points)))
                .collect();
        }
        if area.is_positive() && area != original && outline.form != Form::Windows {
            // The overlap of two bounding rectangles can be empty inside
            // a concave or subtracted path after unplugging a monitor.
            area = outline.trimmed_bounds(area, selection.capture.polygon_corner_radius);
        }
        outline.source = Some(area);
        area.is_positive().then_some((area, outline))
    }
}

pub(in crate::selection) struct Restore {
    entry: RecentRegion,
    index: usize,
    count: usize,
}

impl Restore {
    pub(in crate::selection) fn apply(self, selection: &mut Selection) -> bool {
        self.apply_with(selection, &Catalog::default())
    }

    fn apply_with(self, selection: &mut Selection, catalog: &Catalog) -> bool {
        let Some((area, outline)) = self.entry.resolve(selection, catalog) else {
            return false;
        };
        selection.history_index = Some(self.index);
        selection.status = tr!(
            capture_selection_history_shortcuts,
            self.index + 1,
            self.count
        );
        selection.outline = outline;
        selection.overlay.clear();
        selection.set_area(area);
        true
    }
}

impl Selection {
    pub(in crate::selection) fn record_region(&self, ctx: &Context) {
        let limit = self.capture.region_history_capacity as usize;
        if limit == 0 {
            return;
        }
        let Some(entry) = RecentRegion::from_selection(self) else {
            return;
        };
        ctx.data_mut(|d| {
            let entries = d.get_temp_mut_or_default::<Vec<RecentRegion>>(region_list());
            entries.retain(|e| e != &entry);
            entries.insert(0, entry.clone());
            entries.truncate(limit);
        });
        if let Some(worker) = worker(ctx) {
            worker.send(Request::Region(entry));
        }
    }

    pub(in crate::selection) fn recall(&mut self, ctx: &Context, reverse: bool) -> Option<Action> {
        if self.history_image.is_some()
            || self.history_load.is_some()
            || (!self.screen && self.source.window.is_none())
            || !self.marks.is_empty()
            || self.drag.is_some()
            || self.line.is_some()
        {
            return None;
        }
        let count = ctx.data_mut(|d| {
            d.get_temp_mut_or_default::<Vec<RecentRegion>>(region_list())
                .len()
        });
        let current = self.history_index.filter(|&i| i < count);
        // Both keys start with the newest valid entry. If the latest display
        // is disconnected, Shift+R must keep scanning toward older entries.
        let reverse = reverse && current.is_some();
        let mut index = current;
        let catalog = Catalog::default();
        for _ in 0..count {
            let next = match index {
                None => 0,
                Some(0) if reverse && self.capture.cycle_region_history => count - 1,
                Some(i) if reverse => i.checked_sub(1)?,
                Some(i) if i + 1 < count => i + 1,
                Some(_) if self.capture.cycle_region_history => 0,
                Some(_) => break,
            };
            if current == Some(next) {
                break;
            }
            index = Some(next);
            let entry = ctx.data_mut(|d| {
                d.get_temp_mut_or_default::<Vec<RecentRegion>>(region_list())
                    .get(next)
                    .cloned()
            })?;
            if matches!(&entry, RecentRegion::Detailed(data) if !matches!(data.shape, SavedShape::Rect))
                && matches!(self.mode, Mode::Video | Mode::Quick | Mode::Scroll)
            {
                continue;
            }
            let window = if let Some(key) = entry.window() {
                if !cfg!(windows) && Snapshot::use_hdr(self.mode, &self.capture) {
                    continue;
                }
                let Some((id, _)) = catalog.resolve(key) else {
                    continue;
                };
                Some(id)
            } else {
                None
            };
            let restore = Restore {
                entry,
                index: next,
                count,
            };
            if window != self.source.window {
                let mut target = if window.is_some() {
                    Target {
                        window,
                        ..Default::default()
                    }
                } else {
                    self.return_screen.unwrap_or_default()
                };
                target.cursor = self.source.cursor;
                self.history_restore = Some(restore);
                return Some(Action::SwitchSource(target));
            }
            if restore.apply_with(self, &catalog) {
                return None;
            }
        }
        if current.is_none() {
            self.status = tr!(no_recent_selections).into();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moved_polygon_round_trips_and_history_skips_disconnected_displays() {
        let ctx = Context::default();
        let mut selection = Selection::frozen(
            Target::default(),
            Mode::Screenshot,
            PathBuf::new(),
            RgbaImage::new(80, 60),
            to_rect([-40, 30, 40, 30]),
            2.,
        );
        selection.screen = true;
        selection.capture.polygon_corner_radius = 3;
        selection.outline = Outline {
            form: Form::Polygon,
            source: Some(to_rect([4, 6, 10, 10])),
            path: vec![pos2(4., 6.), pos2(14., 6.), pos2(4., 16.)],
            edits: vec![(true, vec![pos2(5., 8.), pos2(7., 8.), pos2(6., 11.)])],
            ..Default::default()
        };
        let moved = to_rect([10, 12, 40, 20]);
        selection.set_area(moved);
        let mut expected = RgbaImage::from_pixel(40, 20, image::Rgba([41; 4]));
        let mut actual = expected.clone();
        selection.outline.mask(&mut expected, false, 3.);
        let saved = RecentRegion::from_selection(&selection).unwrap();
        let older: RecentRegion = serde_json::from_str("[-42,32,12,8]").unwrap();
        let entries = vec![
            RecentRegion::Rect([200, 400, 80, 30]),
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap(),
            older,
        ];
        ctx.data_mut(|d| d.insert_temp(region_list(), entries));
        selection.reset();
        selection.recall(&ctx, true);
        assert_eq!(selection.selected, Some(moved));
        selection.outline.mask(&mut actual, false, 0.);
        assert_eq!(actual, expected);
        selection.recall(&ctx, false);
        assert_eq!(selection.selected, Some(to_rect([0, 4, 20, 16])));
        assert!(!selection.outline.complete());
        selection.capture.cycle_region_history = true;
        selection.recall(&ctx, false);
        assert_eq!(selection.selected, Some(moved));
    }

    #[test]
    fn persisted_window_history_rejects_ambiguous_titles_and_stale_handles() {
        let window = desktop::WindowInfo {
            id: 8,
            pid: 0,
            app_name: "test".into(),
            title: "A".into(),
            x: 0,
            y: 0,
            width: 80,
            height: 80,
            minimized: false,
            maximized: false,
            focused: false,
        };
        let catalog = Catalog(OnceCell::from(vec![window.clone()]));
        let saved = catalog.key(8, Some(0)).unwrap();
        let disk = serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        let second = desktop::WindowInfo {
            id: 10,
            ..window.clone()
        };
        let catalog = Catalog(OnceCell::from(vec![second.clone()]));
        assert_eq!(catalog.resolve(&saved), None);
        assert_eq!(catalog.resolve(&disk), Some((10, 0)));
        let catalog = Catalog(OnceCell::from(vec![window, second]));
        assert_eq!(catalog.resolve(&disk), None);
        assert_eq!(catalog.resolve(&saved), Some((8, 0)));
    }
}
