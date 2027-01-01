use super::*;
use ritsukage_settings_core::annotation::AnnotationToolStyle;

pub(in crate::selection) const FILLED_PATH: u16 = 0xff01;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::selection) struct LineStyle {
    pub pattern: u16,
    pub radius: f32,
    pub curved: bool,
    pub start: u8,
    pub end: u8,
    pub arrow: u8,
}

impl Default for LineStyle {
    fn default() -> Self {
        Self {
            pattern: 1,
            radius: 0.,
            curved: false,
            start: 0,
            end: 0,
            arrow: 1,
        }
    }
}

impl LineStyle {
    pub(super) fn from_preferences(style: &AnnotationToolStyle) -> Self {
        let v = &style.properties;
        Self {
            pattern: v["StrokeStyle"].as_u64().unwrap_or(1) as u16,
            radius: v["CornerRadius"].as_f64().unwrap_or_default() as f32,
            curved: v["Curved"].as_bool().unwrap_or(false),
            start: v["StartEndpoint"].as_u64().unwrap_or_default().min(12) as u8,
            end: v["EndEndpoint"].as_u64().unwrap_or_default().min(12) as u8,
            arrow: v["ArrowShape"].as_u64().unwrap_or(1).clamp(1, 10) as u8,
        }
    }
    pub(super) fn save(self, style: &mut AnnotationToolStyle, tool: Tool) {
        let v = &mut style.properties;
        v["StrokeStyle"] = self.pattern.into();
        match tool {
            Tool::Rectangle => v["CornerRadius"] = self.radius.into(),
            Tool::Arrow => v["ArrowShape"] = self.arrow.into(),
            Tool::Polyline => {
                v["Curved"] = self.curved.into();
                v["StartEndpoint"] = self.start.into();
                v["EndEndpoint"] = self.end.into();
            }
            _ => {}
        }
    }
    pub fn endpoints_enabled(self) -> bool {
        self.start != 0 || self.end != 0
    }

    pub fn toggle_endpoints(&mut self, ctx: &Context) {
        let key = egui::Id::unique("polyline-ends");
        if self.endpoints_enabled() {
            ctx.data_mut(|d| d.insert_temp(key, (self.start, self.end)));
            self.start = 0;
            self.end = 0;
        } else {
            (self.start, self.end) = ctx.data(|d| d.get_temp(key)).unwrap_or((0u8, 12u8));
        }
    }

    pub fn preview(
        self,
        painter: &Painter,
        tool: Tool,
        pts: Vec<Pos2>,
        stroke: Stroke,
        fill: bool,
        scale: f32,
    ) {
        self.draw(
            tool,
            pts,
            stroke.width,
            fill,
            scale,
            |mut points, fill, width, pattern| {
                if fill {
                    if points.first() == points.last() {
                        points.pop();
                    }
                    if pattern == FILLED_PATH || (tool == Tool::Arrow && self.arrow == 4) {
                        fill_preview(painter, &points, stroke.color);
                    } else {
                        painter.add(Shape::convex_polygon(points, stroke.color, Stroke::NONE));
                    }
                } else {
                    let stroke = Stroke::new(width, stroke.color);
                    let dash = pattern_dashes(pattern);
                    if dash.is_empty() {
                        painter.add(Shape::line(points, stroke));
                    } else {
                        let lengths = [dash[0] * width, width, width];
                        painter.extend(Shape::dashed_line_with_offset(
                            &points,
                            stroke,
                            &lengths[..dash.len()],
                            &[2. * width; 3][..dash.len()],
                            0.,
                        ));
                    }
                }
            },
        );
    }
    pub(super) fn render(
        self,
        canvas: &mut PixmapMut<'_>,
        paint: &Paint<'_>,
        tool: Tool,
        pts: Vec<Pos2>,
        width: f32,
        fill: bool,
        options: MarkOptions,
    ) {
        self.draw(
            tool,
            pts,
            width,
            fill,
            1.,
            |points, filled, width, pattern| {
                let mut path = PathBuilder::new();
                path.move_to(points[0].x, points[0].y);
                for point in &points[1..] {
                    path.line_to(point.x, point.y);
                }
                if filled || points.first() == points.last() {
                    path.close();
                }
                let Some(path) = path.finish() else { return };
                if filled {
                    canvas.fill_path(&path, paint, FillRule::Winding, Transform::identity(), None);
                } else {
                    let line = matches!(tool, Tool::Line | Tool::Polyline);
                    let mut stroke = tiny_skia::Stroke {
                        width,
                        line_cap: if line { options.cap } else { LineCap::Round },
                        line_join: if line { options.join } else { LineJoin::Round },
                        ..Default::default()
                    };
                    let dashes = pattern_dashes(pattern);
                    if !dashes.is_empty() {
                        let distances = dashes
                            .iter()
                            .flat_map(|&d| [width * d, width * 2.])
                            .collect();
                        stroke.dash = tiny_skia::StrokeDash::new(distances, 0.);
                    }
                    canvas.stroke_path(&path, paint, &stroke, Transform::identity(), None);
                }
            },
        );
    }

    // Preview and exported image share the same outline, including the trimmed shaft.
    fn draw(
        self,
        tool: Tool,
        mut pts: Vec<Pos2>,
        width: f32,
        fill: bool,
        scale: f32,
        mut path: impl FnMut(Vec<Pos2>, bool, f32, u16),
    ) {
        if matches!(tool, Tool::Rectangle | Tool::Ellipse) {
            let r = Rect::from_points(&pts);
            let half = r.size() * 0.5;
            let radius = if tool == Tool::Ellipse {
                half
            } else {
                Vec2::splat((self.radius * scale).min(half.min_elem()).max(0.))
            };
            let inset = half - radius;
            pts.clear();
            let steps = ((radius.max_elem() / scale).sqrt() * 1.8)
                .ceil()
                .clamp(1., 64.) as usize;
            for (i, corner) in [vec2(1., 1.), vec2(-1., 1.), vec2(-1., -1.), vec2(1., -1.)]
                .into_iter()
                .enumerate()
            {
                let center = r.center() + corner * inset;
                if radius == Vec2::ZERO {
                    pts.push(center);
                    continue;
                }
                for j in 0..=steps {
                    let angle = (i as f32 + j as f32 / steps as f32) * std::f32::consts::FRAC_PI_2;
                    pts.push(center + radius * Vec2::angled(angle));
                }
            }
            pts.push(pts[0]);
            path(pts, fill, width, self.pattern);
            return;
        }
        if tool == Tool::Pen {
            path(pts, false, width, self.pattern);
            return;
        }
        if matches!(tool, Tool::Arrow | Tool::Line) && pts.len() == 3 {
            let [a, c, b] = [pts[0], pts[1], pts[2]];
            let steps = ((a.distance(c) + c.distance(b)) / (6. * scale))
                .ceil()
                .clamp(8., 256.) as usize;
            pts = (0..=steps)
                .map(|i| {
                    let t = i as f32 / steps as f32;
                    a.lerp(c, t).lerp(c.lerp(b, t), t)
                })
                .collect();
        } else if self.curved && tool == Tool::Polyline && pts.len() > 2 {
            pts = spline(&pts, scale);
        }
        if tool != Tool::Arrow && self.pattern == FILLED_PATH && pts.len() >= 3 {
            path(pts, true, width, self.pattern);
            return;
        }
        let mut start = self.start;
        let mut end = self.end;
        let mut size = (width * 3.).max(8. * scale);
        let mut ticks = false;
        if tool == Tool::Arrow {
            let length = pts.windows(2).map(|p| p[0].distance(p[1])).sum::<f32>();
            let bilateral = matches!(self.arrow, 2 | 7 | 8 | 10);
            size = (width * 4.)
                .max(10. * scale)
                .min(length / if bilateral { 2.5 } else { 1.25 });
            end = match self.arrow {
                5 => 0,
                6 | 7 => 2,
                9 | 10 => 1,
                _ => 12,
            };
            start = if bilateral { end } else { 0 };
            ticks = matches!(self.arrow, 5 | 8);
            if matches!(self.arrow, 3 | 4) {
                let points = tapered(&pts, size, width.min(size / 3.));
                path(
                    points,
                    self.arrow == 4,
                    (width * 0.4).max(0.75 * scale),
                    self.pattern,
                );
                return;
            }
        }
        let trim = |kind| match kind {
            2 if tool == Tool::Arrow => 0.9,
            2..=7 => 1.,
            11 => 0.8,
            12 if tool == Tool::Arrow => 0.65,
            12 => 2. / 3.,
            _ => 0.,
        };
        let total = size * (trim(start) + trim(end));
        let shaft_scale = if total > 0. && tool != Tool::Arrow {
            let length = pts.windows(2).map(|p| p[0].distance(p[1])).sum::<f32>();
            ((length - width * 2.) / total).clamp(0., 1.)
        } else {
            1.
        };
        for (kind, reverse) in [(start, true), (end, false)] {
            if kind == 0 && !ticks {
                continue;
            }
            let last = pts.len() - 1;
            let index = if reverse { 0 } else { last };
            let tip = pts[index];
            let adjacent = if reverse { pts[1] } else { pts[last - 1] };
            let v = (tip - adjacent).normalized() * size;
            let side = vec2(-v.y, v.x) * 0.5;
            let back = tip - v;
            let center = tip - v * 0.5;
            if ticks {
                path(vec![tip - side * 1.3, tip + side * 1.3], false, width, 1);
            }
            if kind == 0 {
                continue;
            }
            let trim = trim(kind);
            if trim > 0. {
                trim_end(&mut pts, reverse, size * trim * shaft_scale);
            }
            let head = match kind {
                1 | 10 => vec![back + side, tip, back - side],
                2 | 3 => vec![tip, back + side, back - side, tip],
                4 | 5 => (0..=36)
                    .map(|i| {
                        center + Vec2::angled(std::f32::consts::TAU * i as f32 / 36.) * size * 0.5
                    })
                    .collect(),
                6 | 7 => vec![tip, center + side, back, center - side, tip],
                8 | 9 => {
                    if kind == 9 {
                        path(vec![center + side, tip + v * 0.5 - side], false, width, 1);
                    }
                    vec![center - side, tip + v * 0.5 + side]
                }
                _ => vec![tip, back + side, tip - v * trim, back - side, tip],
            };
            path(
                head,
                matches!(kind, 2 | 4 | 6 | 11 | 12),
                if kind == 10 { width * 0.5 } else { width },
                1,
            );
        }
        path(pts, false, width, self.pattern);
    }
}

// A fan of triangles would paint outside a concave arrow or filled polyline.
pub(super) fn fill_preview(painter: &Painter, points: &[Pos2], color: Color32) {
    let mut levels: Vec<_> = points.iter().map(|p| p.y).collect();
    levels.sort_unstable_by(f32::total_cmp);
    levels.dedup();
    let mut mesh = egui::Mesh::default();
    let mut edges = Vec::new();
    for band in levels.windows(2) {
        let (top, bottom) = (band[0], band[1]);
        edges.clear();
        for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
            if a.y.min(b.y) > top || a.y.max(b.y) < bottom {
                continue;
            }
            let x = |y| a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y));
            edges.push((x(top), x(bottom), if b.y > a.y { 1 } else { -1 }));
        }
        edges.sort_unstable_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
        let mut winding = 0;
        for pair in edges.windows(2) {
            winding += pair[0].2;
            if winding == 0 {
                continue;
            }
            let i = mesh.vertices.len() as u32;
            for &(x1, x2, _) in pair {
                mesh.colored_vertex(egui::pos2(x1, top), color);
                mesh.colored_vertex(egui::pos2(x2, bottom), color);
            }
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i + 1, i + 2, i + 3);
        }
    }
    painter.add(Shape::mesh(mesh));
}

fn pattern_dashes(pattern: u16) -> &'static [f32] {
    match pattern {
        2 => &[2.],
        3 => &[1.],
        4 => &[2., 1.],
        5 => &[2., 1., 1.],
        _ => &[],
    }
}

fn trim_end(points: &mut Vec<Pos2>, start: bool, mut remaining: f32) {
    if start {
        points.reverse();
    }
    while points.len() > 1 {
        let n = points.len() - 1;
        let segment = points[n].distance(points[n - 1]);
        if segment > remaining || n == 1 {
            let step = (points[n - 1] - points[n]).normalized() * remaining.min(segment);
            points[n] += step;
            break;
        }
        points.pop();
        remaining -= segment;
    }
    if start {
        points.reverse();
    }
}

fn tapered(pts: &[Pos2], size: f32, width: f32) -> Vec<Pos2> {
    let tip = pts[pts.len() - 1];
    let mut body = pts.to_vec();
    trim_end(&mut body, false, size);
    let neck = body[body.len() - 1];
    let side = |v: Vec2| vec2(-v.y, v.x).normalized();
    let normal = side(tip - pts[pts.len() - 2]);
    let mut result = vec![body[0]];
    for sign in [1., -1.] {
        let mut edge = Vec::with_capacity(body.len());
        for i in 1..body.len() - 1 {
            let factor = i as f32 / (body.len() - 1) as f32;
            edge.push(body[i] + side(body[i + 1] - body[i - 1]) * width * factor * sign);
        }
        edge.push(neck + normal * width * sign);
        edge.push(neck + normal * size * 0.5 * sign);
        if sign < 0. {
            edge.reverse();
        } else {
            edge.push(tip);
        }
        result.extend(edge);
    }
    result.push(body[0]);
    result
}

pub(super) fn spline(points: &[Pos2], scale: f32) -> Vec<Pos2> {
    let mut result = vec![points[0]];
    for (i, pair) in points.windows(2).enumerate() {
        let a = pair[0];
        let b = pair[1];
        let c = a + (b - points[i.saturating_sub(1)]) / 6.;
        let d = b - (points[(i + 2).min(points.len() - 1)] - a) / 6.;
        let steps = (a.distance(b) / (5. * scale)).ceil().clamp(6., 128.) as usize;
        for j in 1..=steps {
            let t = j as f32 / steps as f32;
            let mid = c.lerp(d, t);
            result.push(a.lerp(c, t).lerp(mid, t).lerp(mid.lerp(d.lerp(b, t), t), t));
        }
    }
    result
}
