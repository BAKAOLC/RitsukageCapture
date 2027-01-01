use super::AnnotationError;
use ab_glyph::{point, Font, FontRef, ScaleFont};
use fontdb::{Database, Family, Query, Style, Weight};
use image::{Pixel, Rgba, RgbaImage};
use std::sync::OnceLock;

/// Rasterize using a local system face. Font files are mapped only while drawing.
pub fn text_image(text: &str, size: f32, color: [u8; 4]) -> Result<RgbaImage, AnnotationError> {
    styled_text_image(text, size, color, "", false, false)
}

pub fn styled_text_image(
    text: &str,
    size: f32,
    color: [u8; 4],
    family: &str,
    bold: bool,
    italic: bool,
) -> Result<RgbaImage, AnnotationError> {
    static FONTS: OnceLock<Database> = OnceLock::new();
    let db = FONTS.get_or_init(|| {
        let mut db = Database::new();
        db.load_system_fonts();
        db
    });
    let families = [
        Family::Name(family),
        Family::Name("Microsoft YaHei UI"),
        Family::Name("Microsoft YaHei"),
        Family::Name("PingFang SC"),
        Family::Name("Noto Sans CJK SC"),
        Family::Name("WenQuanYi Micro Hei"),
        Family::Name("Source Han Sans SC"),
        Family::Name("DejaVu Sans"),
        Family::SansSerif,
    ];
    let face = db
        .query(&Query {
            families: &families,
            weight: if bold { Weight::BOLD } else { Weight::NORMAL },
            style: if italic { Style::Italic } else { Style::Normal },
            ..Default::default()
        })
        .or_else(|| db.faces().next().map(|face| face.id))
        .ok_or(AnnotationError::NoFont)?;
    let synthetic_italic = italic && db.face(face).is_some_and(|f| f.style == Style::Normal);
    let synthetic_bold = bold && db.face(face).is_some_and(|f| f.weight < Weight::BOLD);
    db.with_face_data(face, |bytes, index| {
        let face =
            FontRef::try_from_slice_and_index(bytes, index).map_err(|_| AnnotationError::NoFont)?;
        let font = face.as_scaled(size.clamp(1.0, 512.0));
        let line = (font.height() + font.line_gap()).ceil();
        let mut glyphs = Vec::new();
        let mut pen = point(0.0, font.ascent());
        let mut right = 1.0f32;
        let mut previous = None;
        for c in text.chars() {
            if c == '\n' {
                pen.x = 0.0;
                pen.y += line;
                previous = None;
                continue;
            }
            if c == '\r' {
                continue;
            }
            let id = font.glyph_id(c);
            if let Some(prev) = previous {
                pen.x += font.kern(prev, id);
            }
            let mut glyph = font.scaled_glyph(c);
            glyph.position = pen;
            glyphs.push(glyph);
            pen.x += font.h_advance(id);
            right = right.max(pen.x);
            previous = Some(id);
        }
        let extra = if synthetic_bold {
            (size / 32.).ceil() as u32
        } else {
            0
        };
        let slant = if synthetic_italic { line * 0.18 } else { 0. };
        let width = (right + slant).ceil() as u32 + extra;
        let height = (pen.y - font.descent()).ceil().max(1.0) as u32;
        if u64::from(width) * u64::from(height) > 16_777_216 {
            return Err(AnnotationError::InvalidPixels);
        }
        let mut out = RgbaImage::new(width, height);
        for glyph in glyphs {
            if let Some(shape) = face.outline_glyph(glyph) {
                let bounds = shape.px_bounds();
                shape.draw(|x, y, coverage| {
                    let y = y as i32 + bounds.min.y as i32;
                    let dx = (slant * (1. - (y as f32 % line) / line)).round() as i32;
                    let x = x as i32 + bounds.min.x as i32 + dx;
                    for offset in 0..=extra {
                        if let Some(dst) =
                            out.get_pixel_mut_checked((x + offset as i32) as u32, y as u32)
                        {
                            let mut src = color;
                            src[3] = (coverage * f32::from(src[3])).round() as u8;
                            dst.blend(&Rgba(src));
                        }
                    }
                });
            }
        }
        Ok(out)
    })
    .ok_or(AnnotationError::NoFont)?
}
