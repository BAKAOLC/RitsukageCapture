use crate::DocumentError;
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};

const MM: f64 = 72.0 / 25.4;
pub(super) const MAX_PAGES: usize = 4096;
const MAX_POINTS: f64 = 14_400.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentPaperSize {
    #[default]
    Original,
    A4,
    A3,
    Letter,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentOrientation {
    #[default]
    Automatic,
    Portrait,
    Landscape,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentPageMode {
    #[default]
    Fit,
    Paginate,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentPaginationDirection {
    #[default]
    Vertical,
    Horizontal,
}

/// Margins in millimeters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocumentMargins {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl DocumentMargins {
    pub fn uniform(mm: f64) -> Self {
        Self {
            left: mm,
            top: mm,
            right: mm,
            bottom: mm,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocumentOutputOptions {
    #[serde(alias = "paperSize")]
    pub paper_size: DocumentPaperSize,
    pub orientation: DocumentOrientation,
    #[serde(alias = "pageMode")]
    pub page_mode: DocumentPageMode,
    #[serde(alias = "paginationDirection")]
    pub pagination_direction: DocumentPaginationDirection,
    #[serde(alias = "widthMillimeters")]
    pub width_millimeters: f64,
    #[serde(alias = "heightMillimeters")]
    pub height_millimeters: f64,
    pub margins: DocumentMargins,
    pub dpi: f64,
    #[serde(deserialize_with = "background_rgb")]
    pub background: [u8; 3],
    pub lossless: bool,
    pub quality: u8,
    pub overwrite: bool,
}

fn background_rgb<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<[u8; 3], D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Background {
        Rgb([u8; 3]),
        Hex(String),
    }
    match Background::deserialize(deserializer)? {
        Background::Rgb(rgb) => Ok(rgb),
        Background::Hex(color) => {
            use serde::de::Error;
            let rgb = color
                .strip_prefix('#')
                .filter(|s| s.len() == 6)
                .and_then(|s| u32::from_str_radix(s, 16).ok())
                .ok_or_else(|| D::Error::custom(tr!(document_invalid_background_color)))?;
            let [_, r, g, b] = rgb.to_be_bytes();
            Ok([r, g, b])
        }
    }
}

impl Default for DocumentOutputOptions {
    fn default() -> Self {
        Self {
            paper_size: DocumentPaperSize::Original,
            orientation: DocumentOrientation::Automatic,
            page_mode: DocumentPageMode::Fit,
            pagination_direction: DocumentPaginationDirection::Vertical,
            width_millimeters: 210.,
            height_millimeters: 297.,
            margins: DocumentMargins::default(),
            dpi: 96.,
            background: [255; 3],
            lossless: true,
            quality: 90,
            overwrite: false,
        }
    }
}

/// Top-left origin. Source coordinates are pixels, all other units are points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DocumentPageLayout {
    pub width_points: f64,
    pub height_points: f64,
    pub source_x: f64,
    pub source_y: f64,
    pub source_width: f64,
    pub source_height: f64,
    pub destination_x: f64,
    pub destination_y: f64,
    pub destination_width: f64,
    pub destination_height: f64,
}

pub fn page_layouts(
    width: u32,
    height: u32,
    options: &DocumentOutputOptions,
) -> Result<Vec<DocumentPageLayout>, DocumentError> {
    use DocumentError::Layout;
    use DocumentPaperSize::*;
    if width == 0 || height == 0 {
        return Err(DocumentError::EmptyContent);
    }
    if !options.dpi.is_finite() || options.dpi <= 0. || options.quality > 100 {
        return Err(Layout(tr!(document_invalid_dpi_or_quality)));
    }
    let m = options.margins;
    let [left, top, right, bottom] = [m.left, m.top, m.right, m.bottom].map(|mm| mm * MM);
    if [left, top, right, bottom]
        .iter()
        .any(|v| !v.is_finite() || *v < 0.)
    {
        return Err(Layout(tr!(document_negative_margins)));
    }
    let (w, h) = (width as f64, height as f64);
    let original = 72. / options.dpi;
    let (mut pw, mut ph) = match options.paper_size {
        Original => {
            // A very long screenshot still fits on one page without discarding pixels.
            let scale = original
                .min((MAX_POINTS - left - right) / w)
                .min((MAX_POINTS - top - bottom) / h);
            (
                (w * scale + left + right).min(MAX_POINTS),
                (h * scale + top + bottom).min(MAX_POINTS),
            )
        }
        A4 => (210. * MM, 297. * MM),
        A3 => (297. * MM, 420. * MM),
        Letter => (612., 792.),
        Custom => (
            options.width_millimeters * MM,
            options.height_millimeters * MM,
        ),
    };
    if ![pw, ph].iter().all(|v| *v > 0. && *v <= MAX_POINTS) {
        return Err(Layout(tr!(document_invalid_paper_size)));
    }
    if options.paper_size != Original {
        let landscape = match options.orientation {
            DocumentOrientation::Automatic => w > h,
            DocumentOrientation::Landscape => true,
            DocumentOrientation::Portrait => false,
        };
        if landscape != (pw > ph) {
            std::mem::swap(&mut pw, &mut ph);
        }
    }
    let (cw, ch) = (pw - left - right, ph - top - bottom);
    if cw <= 0. || ch <= 0. {
        return Err(Layout(tr!(document_margins_too_large)));
    }
    let fit = options.paper_size == Original || options.page_mode == DocumentPageMode::Fit;
    let vertical = options.pagination_direction == DocumentPaginationDirection::Vertical;
    let scale = if fit {
        original.min(cw / w).min(ch / h)
    } else {
        original.min(if vertical { cw / w } else { ch / h })
    };
    let length = if vertical { h } else { w };
    let slice = if fit {
        length
    } else {
        (if vertical { ch } else { cw }) / scale
    };
    let count = (length / slice).ceil() as usize;
    if count > MAX_PAGES {
        return Err(Layout(tr!(pdf_page_limit_exceeded)));
    }
    Ok((0..count)
        .map(|index| {
            let start = index as f64 * slice;
            let size = (length - start).min(slice);
            let (sw, sh) = if vertical { (w, size) } else { (size, h) };
            DocumentPageLayout {
                width_points: pw,
                height_points: ph,
                source_x: if vertical { 0. } else { start },
                source_y: if vertical { start } else { 0. },
                source_width: sw,
                source_height: sh,
                destination_x: left
                    + if fit || vertical {
                        (cw - sw * scale) / 2.
                    } else {
                        0.
                    },
                destination_y: top
                    + if fit || !vertical {
                        (ch - sh * scale) / 2.
                    } else {
                        0.
                    },
                destination_width: sw * scale,
                destination_height: sh * scale,
            }
        })
        .collect())
}
