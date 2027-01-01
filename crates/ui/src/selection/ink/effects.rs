use super::*;
use ritsukage_settings_core::annotation::AnnotationToolStyle;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::selection) struct EffectStyle {
    pub brush: bool,
    pub rectangle: bool,
    pub translucent: bool,
    pub opacity: f32,
    pub ellipse: bool,
    pub border: bool,
    pub thickness: f32,
}

impl Default for EffectStyle {
    fn default() -> Self {
        Self {
            brush: false,
            rectangle: false,
            translucent: false,
            opacity: 0.5,
            ellipse: false,
            border: false,
            thickness: 12.,
        }
    }
}

impl EffectStyle {
    pub(super) fn load(&mut self, style: &AnnotationToolStyle, tool: Tool) {
        let v = &style.properties;
        match tool {
            Tool::Mosaic | Tool::Blur | Tool::SmartErase => {
                self.brush = v["PixelPath"].as_u64().unwrap_or(1) == 1;
                self.thickness = style.thickness;
            }
            Tool::Eraser => self.rectangle = v["PixelPath"].as_u64() == Some(0),
            Tool::Marker => {
                self.rectangle = v["MarkerPath"].as_u64() == Some(1);
                self.translucent = v["MarkerBlend"].as_u64() == Some(1);
                self.opacity = v["Opacity"].as_f64().unwrap_or(0.5) as f32;
            }
            Tool::Spotlight => {
                self.ellipse = v["SpotlightEllipse"].as_bool().unwrap_or(false);
                self.border = v["SpotlightStroke"].as_bool().unwrap_or(false);
                self.thickness = style.thickness;
            }
            _ => {}
        }
    }
    pub(super) fn save(self, style: &mut AnnotationToolStyle, tool: Tool) {
        let v = &mut style.properties;
        match tool {
            Tool::Mosaic | Tool::Blur | Tool::SmartErase => {
                v["PixelPath"] = u8::from(self.brush).into();
                style.thickness = self.thickness;
            }
            Tool::Eraser => v["PixelPath"] = u8::from(!self.rectangle).into(),
            Tool::Marker => {
                v["MarkerPath"] = u8::from(self.rectangle).into();
                v["MarkerBlend"] = u8::from(self.translucent).into();
                v["Opacity"] = self.opacity.into();
            }
            Tool::Spotlight => {
                v["SpotlightEllipse"] = self.ellipse.into();
                v["SpotlightStroke"] = self.border.into();
                style.thickness = self.thickness;
            }
            _ => {}
        }
    }
}

impl Mark {
    pub(in crate::selection) fn pixel_brush(&self) -> bool {
        matches!(self.tool, Tool::Mosaic | Tool::Blur | Tool::SmartErase)
            && self.options.effect.brush
    }

    pub(in crate::selection) fn freehand(&self) -> bool {
        self.tool == Tool::Pen
            || self.tool == Tool::Eraser && !self.options.effect.rectangle
            || self.pixel_brush()
    }

    pub(in crate::selection) fn effect_bounds(&self) -> Rect {
        let area = Rect::from_points(&self.points);
        if self.pixel_brush() {
            let padded = area.expand(self.options.effect.thickness * 0.5);
            Rect::from_min_max(padded.min.floor(), padded.max.ceil())
        } else {
            area
        }
    }

    pub(super) fn brush_path(&self, pts: &[Pos2]) -> Option<tiny_skia::Path> {
        let width = self.options.effect.thickness;
        let head = pts[0];
        if pts.len() == 1 {
            PathBuilder::from_circle(head.x, head.y, width * 0.5)
        } else {
            let mut path = PathBuilder::new();
            path.move_to(head.x, head.y);
            for point in &pts[1..] {
                path.line_to(point.x, point.y);
            }
            path.finish().and_then(|path| {
                path.stroke(
                    &tiny_skia::Stroke {
                        width,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    },
                    1.,
                )
            })
        }
    }

    // Keep the mask and scratch pixels local to the stroke's bounding box.
    pub(super) fn apply_brush(&self, img: &mut RgbaImage, area: Rect, pts: Vec<Pos2>) {
        let [x, y, w, h] = region(area).map(|v| v as u32);
        let Some(shape) = self.brush_path(&pts) else {
            return;
        };
        let mut mask = tiny_skia::Mask::new(w, h).unwrap();
        mask.fill_path(
            &shape,
            FillRule::Winding,
            false,
            Transform::from_translate(-area.min.x, -area.min.y),
        );
        let mut scratch = imageops::crop_imm(img, x, y, w, h).to_image();
        effect(
            &mut scratch,
            Rect::from_min_size(Pos2::ZERO, area.size()),
            self.tool,
            self.width,
        );
        for (i, &covered) in mask.data().iter().enumerate() {
            if covered != 0 {
                let (px, py) = (i as u32 % w, i as u32 / w);
                img.put_pixel(x + px, y + py, *scratch.get_pixel(px, py));
            }
        }
    }

    pub(super) fn spotlight(&self, img: &mut RgbaImage, pts: Vec<Pos2>, ink: Paint<'_>) {
        let (w, h) = img.dimensions();
        let rect = Rect::from_points(&pts);
        let Some(hole) =
            tiny_skia::Rect::from_xywh(rect.min.x, rect.min.y, rect.width(), rect.height())
        else {
            return;
        };
        let style = self.options.effect;
        let mut path = PathBuilder::new();
        if style.ellipse {
            path.push_oval(hole);
        } else {
            path.push_rect(hole);
        }
        let outline = path.finish().unwrap();
        let mut path = PathBuilder::new();
        path.push_rect(tiny_skia::Rect::from_xywh(0., 0., w as f32, h as f32).unwrap());
        path.push_path(&outline);
        let mut canvas = PixmapMut::from_bytes(img, w, h).unwrap();
        let mut shade = Paint::default();
        shade.set_color_rgba8(0, 0, 0, (self.width * 25.5).round() as u8);
        canvas.fill_path(
            &path.finish().unwrap(),
            &shade,
            FillRule::EvenOdd,
            Transform::identity(),
            None,
        );
        if style.border {
            canvas.stroke_path(
                &outline,
                &ink,
                &tiny_skia::Stroke {
                    width: style.thickness,
                    ..Default::default()
                },
                Transform::identity(),
                None,
            );
        }
    }

    pub(super) fn preview_effect(
        &self,
        painter: &Painter,
        pts: &[Pos2],
        rect: Rect,
        stroke: Stroke,
        transform: egui::emath::RectTransform,
    ) -> bool {
        let style = self.options.effect;
        if self.pixel_brush() {
            let tint = Color32::from_black_alpha(150);
            painter.add(Shape::line(pts.to_vec(), Stroke::new(stroke.width, tint)));
            painter.circle_stroke(
                *pts.last().unwrap(),
                stroke.width * 0.5,
                (1., Color32::WHITE),
            );
        } else if matches!(self.tool, Tool::Marker | Tool::Eraser) && style.rectangle {
            let tint = if self.tool == Tool::Marker {
                stroke.color
            } else {
                Color32::from_white_alpha(100)
            };
            painter.rect_filled(rect, 0., tint);
        } else if self.tool == Tool::Spotlight {
            let bounds = painter.clip_rect().union(rect);
            let mut polygon = vec![
                bounds.left_top(),
                bounds.right_top(),
                bounds.right_bottom(),
                bounds.left_bottom(),
                bounds.left_top(),
            ];
            if style.ellipse {
                polygon.extend((0..=64).map(|i| {
                    rect.center()
                        + rect.size() * 0.5 * Vec2::angled(-std::f32::consts::TAU * i as f32 / 64.)
                }));
            } else {
                polygon.extend([
                    rect.left_top(),
                    rect.left_bottom(),
                    rect.right_bottom(),
                    rect.right_top(),
                    rect.left_top(),
                ]);
            }
            strokes::fill_preview(
                painter,
                &polygon,
                Color32::from_black_alpha((self.width * 25.5).round() as u8),
            );
            if style.border {
                let edge = Stroke::new(style.thickness * transform.scale().x, stroke.color);
                if style.ellipse {
                    painter.add(Shape::ellipse_stroke(
                        rect.center(),
                        rect.size() * 0.5,
                        edge,
                    ));
                } else {
                    painter.rect_stroke(rect, 0., edge, StrokeKind::Middle);
                }
            }
        } else {
            return false;
        }
        true
    }
}
