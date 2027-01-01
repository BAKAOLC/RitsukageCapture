//! Live marks are kept in source coordinates. History contains paths, never
//! screen-sized bitmaps. The preview and encoder consume the same raster tiles.
use crate::editor::icons::Icon;
use crate::selection::ink::Tool;
mod compact;
use compact::Compact;
use egui::{
    emath::RectTransform, pos2, vec2, Align, Color32, ColorImage, Context, CursorIcon, Event, Key,
    Layout, PointerButton, Pos2, Rect, Sense, TextureHandle, TextureOptions, Ui, UiBuilder, Vec2,
    ViewportBuilder, ViewportCommand, ViewportId,
};
use image::RgbaImage;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tiny_skia::{
    BlendMode, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};

fn title() -> &'static str {
    tr!(recording_annotations_title)
}
const TILE: u32 = 256;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(32);
const COLORS: [Color32; 8] = [
    Color32::from_rgb(237, 57, 62),
    Color32::from_rgb(255, 140, 20),
    Color32::from_rgb(255, 222, 32),
    Color32::from_rgb(19, 182, 105),
    Color32::from_rgb(0, 114, 250),
    Color32::from_rgb(160, 67, 230),
    Color32::WHITE,
    Color32::BLACK,
];

fn video_tools() -> [(Tool, Icon, &'static str); 8] {
    [
        (Tool::Pen, Icon::Brush, tr!(recording_pen_shortcut)),
        (
            Tool::Marker,
            Icon::Highlight,
            tr!(recording_highlighter_shortcut),
        ),
        (
            Tool::Rectangle,
            Icon::Rectangle,
            tr!(recording_rectangle_shortcut),
        ),
        (Tool::Ellipse, Icon::Ellipse, tr!(recording_ellipse_hint)),
        (Tool::Line, Icon::Line, tr!(recording_line_shortcut)),
        (Tool::Arrow, Icon::Arrow, tr!(recording_arrow_shortcut)),
        (Tool::Text, Icon::Text, tr!(recording_text_shortcut)),
        (Tool::Eraser, Icon::Eraser, tr!(recording_eraser_shortcut)),
    ]
}

struct Draft {
    tool: Tool,
    color: Color32,
    width: f32,
    points: Vec<Pos2>,
    rendered_points: usize,
    fill: bool,
    size: [u32; 2],
}

impl Draft {
    fn extend(&mut self, mut point: Pos2, shift: bool) -> bool {
        let start = if self.tool == Tool::Polyline {
            self.points[self.points.len().saturating_sub(2)]
        } else {
            self.points[0]
        };
        if shift && !self.tool.freehand() {
            let delta = point - start;
            if matches!(self.tool, Tool::Rectangle | Tool::Ellipse | Tool::Spotlight) {
                point = start + vec2(delta.x.signum(), delta.y.signum()) * delta.abs().max_elem();
            } else {
                let step = std::f32::consts::FRAC_PI_4;
                point =
                    start + Vec2::angled((delta.angle() / step).round() * step) * delta.length();
            }
        }
        if self.points.last().unwrap().distance(point) < 0.6 {
            return false;
        }
        if !self.tool.freehand() {
            self.points.truncate(if self.tool == Tool::Polyline {
                self.points.len().saturating_sub(1).max(1)
            } else {
                1
            });
        }
        self.points.push(point);
        true
    }

    fn mark(&self) -> Option<Mark> {
        let a = self.points[0];
        let b = *self.points.last()?;
        let path = if matches!(self.tool, Tool::Rectangle | Tool::Ellipse | Tool::Spotlight) {
            let area = Rect::from_two_pos(a, b);
            let rect =
                tiny_skia::Rect::from_xywh(area.left(), area.top(), area.width(), area.height())?;
            match self.tool {
                Tool::Ellipse => PathBuilder::from_oval(rect)?,
                Tool::Spotlight => {
                    let mut shade = PathBuilder::new();
                    shade.push_rect(tiny_skia::Rect::from_xywh(
                        0.,
                        0.,
                        self.size[0] as f32,
                        self.size[1] as f32,
                    )?);
                    shade.push_rect(rect);
                    shade.finish()?
                }
                _ => PathBuilder::from_rect(rect),
            }
        } else {
            let mut builder = PathBuilder::new();
            builder.move_to(a.x, a.y);
            for p in &self.points[1..] {
                builder.line_to(p.x, p.y);
            }
            if self.points.len() == 1 {
                if !self.tool.freehand() {
                    return None;
                }
                builder.line_to(a.x + 0.01, a.y);
            }
            if self.tool == Tool::Arrow {
                let dir = b - a;
                let head = dir.normalized() * (self.width * 4. + 7.).min(dir.length() * 0.65);
                let normal = vec2(-head.y, head.x) * 0.47;
                for p in [b - head + normal, b - head - normal] {
                    builder.move_to(b.x, b.y);
                    builder.line_to(p.x, p.y);
                }
            }
            builder.finish()?
        };
        let mut color = self.color.to_srgba_unmultiplied();
        if self.tool == Tool::Marker {
            color[3] = color[3].min(98);
        } else if self.tool == Tool::Spotlight {
            color = [0, 0, 0, (self.width.clamp(0., 10.) * 25.5).round() as u8];
        }
        let width = if matches!(self.tool, Tool::Marker | Tool::Eraser) {
            self.width * 4.
        } else {
            self.width
        };
        let bounds = path.bounds();
        let area = Rect::from_min_max(
            pos2(bounds.left(), bounds.top()),
            pos2(bounds.right(), bounds.bottom()),
        )
        .expand(width * 0.5 + 2.);
        Some(Mark {
            area,
            content: Content::Path {
                path,
                color,
                width,
                erase: self.tool == Tool::Eraser,
                fill: self.fill || self.tool == Tool::Spotlight,
            },
        })
    }
}

enum Content {
    Path {
        path: Path,
        color: [u8; 4],
        width: f32,
        erase: bool,
        fill: bool,
    },
    Text(Pixmap),
    Number(usize, Pixmap),
    Watermark(Pixmap),
}

struct Mark {
    area: Rect,
    content: Content,
}

impl Mark {
    fn text(pos: Pos2, text: &str, size: f32, color: Color32) -> Result<Self, String> {
        let mut image =
            ritsukage_annotation_core::text_image(text, size, color.to_srgba_unmultiplied())
                .map_err(|e| e.to_string())?;
        let (w, h) = image.dimensions();
        for px in image.pixels_mut() {
            let a = u16::from(px[3]);
            for c in &mut px.0[..3] {
                *c = ((u16::from(*c) * a + 127) / 255) as u8;
            }
        }
        let pixmap =
            Pixmap::from_vec(image.into_raw(), tiny_skia::IntSize::from_wh(w, h).unwrap()).unwrap();
        Ok(Self {
            area: Rect::from_min_size(pos.round(), vec2(w as f32, h as f32)),
            content: Content::Text(pixmap),
        })
    }

    fn draw(&self, tile: &mut Pixmap, origin: Pos2) {
        match &self.content {
            Content::Path {
                path,
                color: [r, g, b, a],
                width,
                erase,
                fill,
            } => {
                let mut paint = Paint::default();
                paint.set_color_rgba8(*r, *g, *b, *a);
                if *erase {
                    paint.blend_mode = BlendMode::DestinationOut;
                }
                let transform = Transform::from_translate(-origin.x, -origin.y);
                if *fill {
                    tile.fill_path(path, &paint, tiny_skia::FillRule::EvenOdd, transform, None);
                    return;
                }
                let stroke = Stroke {
                    width: *width,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                tile.stroke_path(path, &paint, &stroke, transform, None);
            }
            Content::Watermark(bitmap) => {
                let paint = tiny_skia::PixmapPaint {
                    opacity: 0.3,
                    ..Default::default()
                };
                let dx = (bitmap.width() + 80) as i32;
                let dy = (bitmap.height() + 80) as i32;
                let top = origin.y as i32;
                let left = origin.x as i32;
                for row in top / dy..=(top + tile.height() as i32) / dy {
                    let shift = row % 2 * (dx / 2);
                    for col in (left - shift).max(0) / dx..=(left + tile.width() as i32) / dx {
                        tile.draw_pixmap(
                            col * dx + shift - left,
                            row * dy - top,
                            bitmap.as_ref(),
                            &paint,
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
            Content::Text(bitmap) | Content::Number(_, bitmap) => {
                let delta = self.area.min - origin;
                tile.draw_pixmap(
                    delta.x as i32,
                    delta.y as i32,
                    bitmap.as_ref(),
                    &Default::default(),
                    Transform::identity(),
                    None,
                );
            }
        }
    }
}

struct Tile {
    pixels: RgbaImage,
    texture: Option<TextureHandle>,
}

impl Tile {
    fn render<'a>(area: Rect, marks: impl Iterator<Item = &'a Mark>) -> Option<Self> {
        let mut marks = marks.filter(|m| area.intersects(m.area)).peekable();
        marks.peek()?;
        let (w, h) = (area.width() as u32, area.height() as u32);
        let mut bitmap = Pixmap::new(w, h)?;
        for mark in marks {
            mark.draw(&mut bitmap, area.min);
        }
        let mut visible = false;
        let mut bytes = bitmap.take();
        // The recorder averages alpha-weighted samples when downscaling. Give it
        // straight RGBA, including partially covered antialiasing pixels.
        for px in bytes.chunks_exact_mut(4) {
            let a = u16::from(px[3]);
            if a == 0 {
                continue;
            }
            visible = true;
            if a != 255 {
                for c in &mut px[..3] {
                    *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        visible.then(|| Self {
            pixels: RgbaImage::from_raw(w, h, bytes).unwrap(),
            texture: None,
        })
    }

    fn paint(&mut self, ui: &Ui, dest: Rect) {
        let tex = self.texture.get_or_insert_with(|| {
            let (w, h) = self.pixels.dimensions();
            let image =
                ColorImage::from_rgba_unmultiplied([w as usize, h as usize], self.pixels.as_raw());
            ui.ctx()
                .load_texture("recording-markup", image, TextureOptions::NEAREST)
        });
        ui.painter().image(
            tex.id(),
            dest,
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
    }
}

enum Edit {
    Add(Mark),
    Remove(usize),
    Clear,
}

fn visible_marks(edits: &[Edit]) -> impl DoubleEndedIterator<Item = (usize, &Mark)> + Clone {
    let start = edits
        .iter()
        .rposition(|e| matches!(e, Edit::Clear))
        .map_or(0, |i| i + 1);
    let removed: Vec<_> = edits[start..]
        .iter()
        .filter_map(|e| match e {
            Edit::Remove(index) => Some(*index),
            _ => None,
        })
        .collect();
    edits
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(move |(index, edit)| match edit {
            Edit::Add(mark) if !removed.contains(&index) => Some((index, mark)),
            _ => None,
        })
}

#[derive(Default)]
struct Canvas {
    size: [u32; 2],
    history: Vec<Edit>,
    cursor: usize,
    draft: Option<Draft>,
    preview: Option<Mark>,
    tiles: BTreeMap<(u32, u32), Tile>,
    added: Option<Rect>,
    dirty: bool,
    rebuild: bool,
    last_preview: Option<Instant>,
}

impl Canvas {
    fn push(&mut self, edit: Edit) {
        match &edit {
            Edit::Add(mark) => {
                self.added = Some(self.added.map_or(mark.area, |r| r.union(mark.area)));
                self.dirty = true;
            }
            Edit::Clear | Edit::Remove(_) => self.rebuild = true,
        }
        self.history.truncate(self.cursor);
        self.history.push(edit);
        self.cursor += 1;
    }

    fn move_history(&mut self, redo: bool) {
        self.draft = None;
        self.cursor = if redo {
            (self.cursor + 1).min(self.history.len())
        } else {
            self.cursor.saturating_sub(1)
        };
        self.rebuild = true;
    }

    fn commit(&mut self) {
        if let Some(draft) = self.draft.take() {
            if let Some(mark) = draft.mark() {
                self.push(Edit::Add(mark));
            } else {
                self.dirty = true;
            }
        }
    }

    fn update(&mut self) -> bool {
        if !self.dirty && !self.rebuild {
            return false;
        }
        let mut changed = self.preview.take().map_or(Rect::NOTHING, |m| m.area);
        if let Some(added) = self.added.take() {
            changed = changed.union(added);
        }
        if let Some(draft) = &mut self.draft {
            self.preview = draft.mark();
            if draft.tool.freehand() && draft.rendered_points > 0 {
                // Only the old end cap and the newly appended line segments can
                // have changed. Keep previous tiles for long pen and eraser paths.
                let tail = &draft.points[draft.rendered_points - 1..];
                changed = Rect::from_points(tail).expand(draft.width * 2. + 2.);
            } else if let Some(mark) = &self.preview {
                changed = changed.union(mark.area);
            }
            draft.rendered_points = draft.points.len();
        }
        let [w, h] = self.size;
        let region = Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32));
        let marks = visible_marks(&self.history[..self.cursor])
            .map(|(_, mark)| mark)
            .chain(self.preview.iter());
        if self.rebuild {
            self.tiles.clear();
            changed = marks.clone().fold(Rect::NOTHING, |r, m| r.union(m.area));
        }
        let changed = changed.intersect(region);
        if changed.is_positive() {
            let left = changed.left() as u32 / TILE * TILE;
            let top = changed.top() as u32 / TILE * TILE;
            for y in (top..changed.bottom().ceil() as u32).step_by(TILE as usize) {
                for x in (left..changed.right().ceil() as u32).step_by(TILE as usize) {
                    let area =
                        Rect::from_min_size(pos2(x as f32, y as f32), Vec2::splat(TILE as f32))
                            .intersect(region);
                    if let Some(tile) = Tile::render(area, marks.clone()) {
                        self.tiles.insert((x, y), tile);
                    } else {
                        self.tiles.remove(&(x, y));
                    }
                }
            }
        }
        self.last_preview = Some(Instant::now());
        self.dirty = false;
        self.rebuild = false;
        true
    }

    fn image(&self) -> Option<RgbaImage> {
        if self.tiles.is_empty() {
            return None;
        }
        let mut image = RgbaImage::new(self.size[0], self.size[1]);
        let stride = self.size[0] as usize * 4;
        for (&(x, y), tile) in &self.tiles {
            let mut start = y as usize * stride + x as usize * 4;
            let bytes = tile.pixels.width() as usize * 4;
            for row in tile.pixels.as_raw().chunks_exact(bytes) {
                image.as_mut()[start..start + bytes].copy_from_slice(row);
                start += stride;
            }
        }
        Some(image)
    }
}

pub(super) struct Live {
    compact: Option<Box<Compact>>,
    window_only: bool,
    geometry: Option<([i32; 4], f32)>,
    composite: bool,
    canvas: Canvas,
    tool: Tool,
    color: Color32,
    width: f32,
    text: String,
    error: Option<String>,
}

impl Default for Live {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Live {
    pub(super) fn new(window_only: bool) -> Self {
        Self {
            compact: None,
            window_only,
            geometry: None,
            composite: false,
            canvas: Canvas::default(),
            tool: Tool::Pen,
            color: COLORS[0],
            width: 3.,
            text: String::new(),
            error: None,
        }
    }

    pub(super) fn show(
        &mut self,
        ctx: &Context,
        bounds: [i32; 4],
        mut publish: impl FnMut(Option<RgbaImage>),
    ) -> bool {
        let [x, y, w, h] = bounds;
        let size = [w as u32, h as u32];
        if size != self.canvas.size {
            self.canvas.size = size;
            self.canvas.rebuild = self.canvas.cursor > 0;
        }
        let origin = vec2(x as f32, y as f32);
        let extent = vec2(w as f32, h as f32);
        // Keep a full-monitor drawing surface on the same composited path as
        // the screenshot picker. Its extra row is outside the drawing map.
        let surface = if cfg!(windows) {
            extent + Vec2::Y
        } else {
            extent
        };
        let first_scale = self
            .geometry
            .map_or_else(|| screen_scale(ctx), |(_, scale)| scale);
        let builder = ViewportBuilder::default()
            .with_title(title())
            .with_taskbar(false)
            .with_active(true)
            .with_decorations(false)
            .with_resizable(false)
            .with_has_shadow(false)
            .with_transparent(true)
            .with_clamp_size_to_monitor_size(false)
            .with_position((origin / first_scale).to_pos2())
            .with_inner_size(surface / first_scale);
        // Elsewhere the regular window level leaves the always-on-top controls
        // reachable, even when recording an entire display.
        #[cfg(windows)]
        let builder = builder.with_always_on_top();
        #[cfg(windows)]
        let preparing = self.compact.is_some() && ctx.viewport_id() != ViewportId::ROOT;
        let id = ViewportId::from_hash_of("recording-annotations");
        let keep = crate::show_viewport(ctx, id, builder, |ui, _| {
            let ctx = ui.ctx();
            let scale = screen_scale(ctx);
            let first = self.geometry.is_none();
            if self.geometry != Some((bounds, scale)) {
                self.geometry = Some((bounds, scale));
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition((origin / scale).to_pos2()));
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(surface / scale));
            }
            if first {
                #[cfg(windows)]
                let excluded = native::exclude();
                #[cfg(not(windows))]
                let excluded = false;
                self.composite = excluded || self.window_only;
                // The compositor already includes this window in desktop frames.
                // Remove the encoder's retained copy while that window is visible.
                if !self.composite && !self.canvas.tiles.is_empty() {
                    publish(None);
                }
            }
            #[cfg(windows)]
            if first
                || ctx.input(|i| {
                    i.pointer.primary_pressed()
                        || i.events
                            .iter()
                            .any(|e| matches!(e, Event::WindowFocused(true)))
                })
            {
                native::raise_controls(preparing);
            }
            if ctx.input(|i| i.viewport().close_requested()) || !self.shortcuts(ctx) {
                return false;
            }

            let rect = Rect::from_min_size(ui.max_rect().min, extent / scale);
            let source = Rect::from_min_size(Pos2::ZERO, extent);
            let map = RectTransform::from_to(source, rect);
            let to_source = map.inverse();
            ctx.set_cursor_icon(CursorIcon::Crosshair);
            ctx.input(|i| {
                for event in &i.events {
                    self.pointer(event, to_source, i.modifiers.shift, scale);
                }
                if self.tool == Tool::Polyline
                    && (i.pointer.button_double_clicked(PointerButton::Primary)
                        || i.key_pressed(Key::Enter))
                {
                    self.canvas.commit();
                }
            });
            let wait = self.canvas.last_preview.map_or(Duration::ZERO, |last| {
                PREVIEW_INTERVAL.saturating_sub(last.elapsed())
            });
            if self.canvas.draft.is_some() && self.canvas.dirty && !wait.is_zero() {
                ctx.request_repaint_after(wait);
            } else if self.canvas.update() && self.composite {
                publish(self.canvas.image());
            }
            if self.composite {
                ui.painter()
                    .rect_filled(rect, 0., Color32::from_black_alpha(1));
                ui.painter().rect_stroke(
                    rect,
                    0.,
                    (1., ui.visuals().hyperlink_color),
                    egui::StrokeKind::Inside,
                );
            }
            for (&(x, y), tile) in &mut self.canvas.tiles {
                let (width, height) = tile.pixels.dimensions();
                let area = Rect::from_min_size(
                    pos2(x as f32, y as f32),
                    vec2(width as f32, height as f32),
                );
                tile.paint(ui, map.transform_rect(area));
            }
            true
        });
        if !keep {
            self.finish(publish);
            ctx.request_repaint();
        }
        keep
    }

    pub(super) fn finish(&mut self, mut publish: impl FnMut(Option<RgbaImage>)) {
        self.canvas.commit();
        if self.canvas.update() || (!self.composite && !self.canvas.tiles.is_empty()) {
            publish(self.canvas.image());
        }
        self.geometry = None;
        for tile in self.canvas.tiles.values_mut() {
            tile.texture = None;
        }
    }

    fn pointer(&mut self, event: &Event, map: RectTransform, shift: bool, scale: f32) {
        match event {
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                ..
            } if map.from().contains(*pos) => {
                let p = map.transform_pos(*pos);
                self.error = None;
                if self.compact.is_some() {
                    self.compact_press(p, scale, shift);
                    return;
                }
                if self.tool == Tool::Text {
                    if self.text.trim().is_empty() {
                        self.error = Some(tr!(enter_text_first).into());
                    } else {
                        let size = (14. + 2. * self.width) * scale;
                        match Mark::text(p, &self.text, size, self.color) {
                            Ok(mark) => self.canvas.push(Edit::Add(mark)),
                            Err(e) => self.error = Some(e),
                        }
                    }
                } else {
                    self.canvas.draft = Some(Draft {
                        tool: self.tool,
                        color: self.color,
                        width: self.width * scale,
                        points: vec![p],
                        rendered_points: 0,
                        fill: false,
                        size: self.canvas.size,
                    });
                    self.canvas.dirty = true;
                }
            }
            Event::PointerMoved(pos)
            | Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                ..
            } => {
                if let Some(draft) = &mut self.canvas.draft {
                    self.canvas.dirty |= draft.extend(map.transform_pos_clamped(*pos), shift);
                    if draft.tool != Tool::Polyline && matches!(event, Event::PointerButton { .. })
                    {
                        self.canvas.commit();
                    }
                }
            }
            Event::PointerButton {
                button: PointerButton::Secondary,
                pressed: true,
                ..
            } => {
                if self.canvas.draft.take().is_some() {
                    self.canvas.dirty = true;
                } else {
                    self.canvas.move_history(false);
                }
            }
            Event::WindowFocused(false) => self.canvas.commit(),
            _ => {}
        }
    }

    fn shortcuts(&mut self, ctx: &Context) -> bool {
        crate::input_runtime::remap_current(ctx, crate::Tool::VideoRecording);
        ctx.input(|i| {
            if i.key_pressed(Key::Escape) {
                if self.canvas.draft.take().is_some() {
                    self.canvas.dirty = true;
                    return true;
                }
                return false;
            }
            if i.modifiers.command {
                if i.key_pressed(Key::Z) {
                    self.canvas.move_history(i.modifiers.shift);
                } else if i.key_pressed(Key::Y) {
                    self.canvas.move_history(true);
                }
            } else if i.modifiers.shift && self.compact.is_some() {
                if let Some(tool) = compact::shortcut(i) {
                    self.canvas.commit();
                    self.choose_tool(tool);
                }
            } else if i.modifiers.shift {
                for (key, tool) in [
                    (Key::Num1, Tool::Rectangle),
                    (Key::Num2, Tool::Line),
                    (Key::Num3, Tool::Arrow),
                    (Key::Num5, Tool::Pen),
                    (Key::Num6, Tool::Marker),
                    (Key::Num8, Tool::Text),
                    (Key::Num9, Tool::Eraser),
                ] {
                    if i.key_pressed(key) {
                        self.tool = tool;
                    }
                }
            }
            true
        })
    }

    pub(super) fn publish_changes(&mut self, mut publish: impl FnMut(Option<RgbaImage>)) {
        if self.canvas.update() {
            publish(self.canvas.image());
        }
    }

    pub(super) fn prepare_capture(&mut self) {
        self.geometry = None;
        self.canvas.rebuild = self.canvas.cursor > 0;
    }

    pub(super) fn toolbar(&mut self, ui: &mut Ui) -> bool {
        let area = ui.available_rect_before_wrap();
        let mut keep = true;
        let row = |y: f32| {
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    area.min + vec2(0., y),
                    vec2(area.width(), 30.),
                ))
                .layout(Layout::left_to_right(Align::Center))
        };
        ui.painter().hline(
            area.x_range(),
            area.top() + 35.,
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        let mut tools = ui.new_child(row(39.));
        tools.spacing_mut().button_padding = vec2(2., 2.);
        tools.spacing_mut().item_spacing.x = 3.;
        tools.spacing_mut().interact_size = Vec2::splat(28.);
        for (tool, icon, hint) in video_tools() {
            if icon
                .show(&mut tools, "", self.tool == tool, true)
                .on_hover_text(hint)
                .clicked()
            {
                self.tool = tool;
                self.error = None;
            }
        }
        tools.separator();
        let undo = self.canvas.cursor > 0;
        let redo = self.canvas.cursor < self.canvas.history.len();
        if Icon::Undo
            .show(&mut tools, "", false, undo)
            .on_hover_text(tr!(recording_annotation_undo_shortcut))
            .clicked()
        {
            self.canvas.move_history(false);
        }
        if Icon::Redo
            .show(&mut tools, "", false, redo)
            .on_hover_text(tr!(recording_annotation_redo_shortcut))
            .clicked()
        {
            self.canvas.move_history(true);
        }
        if Icon::Delete
            .show(&mut tools, "", false, !self.canvas.tiles.is_empty())
            .on_hover_text(tr!(clear_annotations))
            .clicked()
        {
            self.canvas.push(Edit::Clear);
        }
        if tools
            .add_sized([50., 28.], egui::Button::new(tr!(done)))
            .on_hover_text(tr!(recording_keep_annotations_shortcut))
            .clicked()
        {
            keep = false;
        }

        let mut styles = ui.new_child(row(74.));
        styles.spacing_mut().item_spacing.x = 2.;
        let accent = styles.visuals().hyperlink_color;
        for color in COLORS {
            let (rect, hit) = styles.allocate_exact_size(Vec2::splat(22.), Sense::click());
            if hit.clicked() {
                self.color = color;
            }
            styles.painter().circle(
                rect.center(),
                7.,
                color,
                (1., styles.visuals().widgets.noninteractive.bg_stroke.color),
            );
            if self.color == color || hit.hovered() {
                styles
                    .painter()
                    .circle_stroke(rect.center(), 10., (1.6, accent));
            }
        }
        styles.separator();
        for width in [1.5, 3., 5., 8.] {
            let (rect, hit) = styles.allocate_exact_size(Vec2::splat(22.), Sense::click());
            let hit = hit.on_hover_text(tr!(recording_stroke_width, width));
            if hit.clicked() {
                self.width = width;
            }
            if self.width == width || hit.hovered() {
                styles
                    .painter()
                    .rect_stroke(rect, 4., (1.5, accent), egui::StrokeKind::Inside);
            }
            styles.painter().circle_filled(
                rect.center(),
                width * 0.85,
                styles.visuals().text_color(),
            );
        }
        styles.add_space(4.);
        let mut typing = false;
        if self.tool == Tool::Text {
            let input = styles.add_sized(
                [styles.available_width().max(80.), 25.],
                egui::TextEdit::singleline(&mut self.text)
                    .hint_text(tr!(drawing_enter_text))
                    .char_limit(128),
            );
            typing = input.has_focus();
            if input.changed() {
                self.error = None;
            }
            if let Some(e) = &self.error {
                input.show_tooltip_text(e);
            }
        }
        if !typing {
            keep &= self.shortcuts(ui.ctx());
        }
        if self.canvas.rebuild {
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        keep
    }
}

fn screen_scale(ctx: &Context) -> f32 {
    if cfg!(target_os = "macos") {
        ctx.zoom_factor()
    } else {
        ctx.pixels_per_point()
    }
}

#[cfg(windows)]
mod native {
    use windows_sys::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            FindWindowW, GetWindowThreadProcessId, SetWindowDisplayAffinity, SetWindowPos,
            HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, WDA_EXCLUDEFROMCAPTURE,
        },
    };

    fn owned(title: &str) -> Option<HWND> {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            let mut pid = 0;
            if hwnd.is_null() {
                return None;
            }
            GetWindowThreadProcessId(hwnd, &mut pid);
            (pid == std::process::id()).then_some(hwnd)
        }
    }

    pub(super) fn exclude() -> bool {
        owned(super::title()).is_some_and(|hwnd| unsafe {
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0
        })
    }

    pub(super) fn raise_controls(preparing: bool) {
        let controls = if preparing {
            // Before recording starts, the compact strip belongs to the video
            // tool. It must remain reachable over a monitor-sized canvas.
            owned(&format!(
                "RitsukageCapture · {}",
                crate::Tool::VideoRecording.title()
            ))
        } else {
            owned(crate::recording_title())
        };
        if let Some(hwnd) = controls {
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotlight_uses_transparent_cutout_and_stroke_deletion_can_be_undone() {
        let mut canvas = Canvas {
            size: [300, 100],
            ..Default::default()
        };
        canvas.draft = Some(Draft {
            tool: Tool::Spotlight,
            color: Color32::RED,
            width: 7.,
            points: vec![pos2(230., 20.), pos2(270., 80.)],
            rendered_points: 0,
            fill: false,
            size: canvas.size,
        });
        canvas.commit();
        canvas.update();
        let mask = canvas.image().unwrap();
        assert_eq!(mask.get_pixel(20, 30).0, [0, 0, 0, 179]);
        assert_eq!(mask.get_pixel(255, 30)[3], 0);
        assert_eq!(mask.get_pixel(256, 30)[3], 0);
        canvas.push(Edit::Remove(0));
        canvas.update();
        assert!(canvas.image().is_none());
        canvas.move_history(false);
        canvas.update();
        assert_eq!(canvas.image().unwrap(), mask);
    }

    #[test]
    fn transparent_marker_crosses_tile_boundary_and_survives_clear_undo() {
        let mut canvas = Canvas {
            size: [289, 39],
            ..Default::default()
        };
        let stroke = |tool, a, b| Draft {
            tool,
            color: Color32::RED,
            width: 2.,
            points: vec![a, b],
            rendered_points: 0,
            fill: false,
            size: [289, 39],
        };
        canvas.draft = Some(stroke(Tool::Marker, pos2(234., 20.), pos2(271., 20.)));
        canvas.commit();
        canvas.update();
        let layer = canvas.image().unwrap();
        assert_eq!(layer.dimensions(), (289, 39));
        for x in [255, 256] {
            assert_eq!(layer.get_pixel(x, 20).0, [255, 0, 0, 98]);
        }
        canvas.draft = Some(stroke(Tool::Eraser, pos2(256., 8.), pos2(256., 28.)));
        canvas.commit();
        canvas.update();
        assert_eq!(canvas.image().unwrap().get_pixel(256, 20)[3], 0);
        canvas.push(Edit::Clear);
        canvas.update();
        assert!(canvas.image().is_none());
        canvas.move_history(false);
        canvas.move_history(false);
        canvas.update();
        assert_eq!(canvas.image().unwrap(), layer);
    }
}
