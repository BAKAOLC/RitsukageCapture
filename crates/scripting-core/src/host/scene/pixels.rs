use super::*;
use std::sync::LazyLock;

type Linear = [f32; 4];
type Encoded = [u16; 4];
const OPAQUE: u16 = 0x3c00;

static SDR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let c = i as f32 / 255.;
        let linear = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        linear * (203. / 80.)
    })
});

pub(super) fn linear_sdr([r, g, b, a]: [u8; 4]) -> Linear {
    let table = &*SDR;
    [
        table[r as usize],
        table[g as usize],
        table[b as usize],
        a as f32 / 255.,
    ]
}

fn encode(pixel: Linear) -> Encoded {
    pixel.map(|v| f16::from_f32(v).to_bits())
}
fn decode(pixel: Encoded) -> Linear {
    pixel.map(|v| f16::from_bits(v).to_f32())
}

enum Samples<'a> {
    Image(&'a [[u8; 4]]),
    Desktop(&'a [[u8; 6]], Option<&'a [u8]>),
    Half(&'a [Encoded]),
}
struct Plane<'a> {
    width: usize,
    height: usize,
    samples: Samples<'a>,
}
impl Plane<'_> {
    fn from_frame(frame: &LayerFrame) -> Plane<'_> {
        let (w, h, samples) = match frame {
            LayerFrame::Half {
                width,
                height,
                rgba,
            } => (*width, *height, Samples::Half(rgba.as_chunks::<4>().0)),
            LayerFrame::Display((image, alpha)) => (
                image.width(),
                image.height(),
                Samples::Desktop(image.as_bytes().as_chunks::<6>().0, alpha.as_deref()),
            ),
            LayerFrame::Sdr(Picture::Raw {
                width,
                height,
                data,
            }) => (*width, *height, Samples::Image(data.as_chunks::<4>().0)),
            LayerFrame::Sdr(Picture::Channel(image)) => (
                image.width(),
                image.height(),
                Samples::Image(image.as_raw().as_chunks::<4>().0),
            ),
        };
        Plane {
            width: w as usize,
            height: h as usize,
            samples,
        }
    }

    #[inline]
    fn bits(&self, index: usize) -> Encoded {
        match self.samples {
            Samples::Half(data) => data[index],
            Samples::Image(data) => encode(linear_sdr(data[index])),
            Samples::Desktop(rgb, alpha) => {
                let [r0, r1, g0, g1, b0, b1] = rgb[index];
                [
                    u16::from_le_bytes([r0, r1]),
                    u16::from_le_bytes([g0, g1]),
                    u16::from_le_bytes([b0, b1]),
                    alpha.map_or(OPAQUE, |m| f16::from_f32(m[index] as f32 / 255.).to_bits()),
                ]
            }
        }
    }

    #[inline]
    fn at(&self, x: i32, y: i32) -> Linear {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return [0.; 4];
        }
        let i = y as usize * self.width + x as usize;
        if let Samples::Image(data) = self.samples {
            linear_sdr(data[i])
        } else {
            decode(self.bits(i))
        }
    }

    fn crop(&self, layer: &Layer, view: &View, fallback: bool) -> Result<Rect> {
        let (w, h) = (self.width as u32, self.height as u32);
        if !fallback {
            if let Some(rect) = view.crop {
                return Ok(rect);
            }
            if let Some(area) = layer.area.as_ref().filter(|a| a.kind != "screen") {
                return area.resolve(w, h);
            }
        }
        Ok([0, 0, w as i32, h as i32])
    }

    // Interpolate associated RGB, then restore straight alpha for effects.
    fn sample(&self, x: Tap, y: Tap) -> Linear {
        if x.frac == 0. && y.frac == 0. {
            return self.at(x.lo, y.lo);
        }
        let top = mix(self.at(x.lo, y.lo), self.at(x.hi, y.lo), x.frac);
        let bottom = mix(self.at(x.lo, y.hi), self.at(x.hi, y.hi), x.frac);
        let mut px = std::array::from_fn(|k| top[k] + (bottom[k] - top[k]) * y.frac);
        if px[3] > 0. {
            let inv = px[3].recip();
            for c in &mut px[..3] {
                *c *= inv;
            }
        }
        px
    }
}

fn mix(a: Linear, b: Linear, t: f32) -> Linear {
    let left = (1. - t) * a[3];
    let right = t * b[3];
    [
        a[0] * left + b[0] * right,
        a[1] * left + b[1] * right,
        a[2] * left + b[2] * right,
        left + right,
    ]
}

#[derive(Clone, Copy)]
struct Tap {
    lo: i32,
    hi: i32,
    frac: f32,
}
fn tap(i: usize, src: i32, len: i32, dst: usize) -> Tap {
    let u = ((i as f32 + 0.5) * (len as f32 / dst as f32) - 0.5).clamp(0., (len - 1) as f32);
    let lo = src.saturating_add(u as i32);
    Tap {
        lo,
        hi: lo.saturating_add(1),
        frac: u.fract(),
    }
}

#[inline]
fn over(dest: &mut Encoded, mut src: Linear, opacity: f32) {
    src[3] *= opacity;
    if src[3] <= 0. {
        return;
    }
    if src[3] >= 1. || dest[3] == 0 {
        *dest = encode(src);
        return;
    }
    let base = decode(*dest);
    let a = src[3];
    let b = (1. - a) * base[3];
    let scale = (a + b).recip();
    for k in 0..3 {
        src[k] = (src[k] * a + base[k] * b) * scale;
    }
    src[3] = a + b;
    *dest = encode(src);
}

#[derive(Default)]
pub(super) struct Scratch {
    tiles: Vec<Linear>,
    columns: Vec<Tap>,
}

struct Canvas<'a> {
    width: usize,
    pixels: &'a mut [Encoded],
}

impl Canvas<'_> {
    fn draw(
        &mut self,
        source: Plane<'_>,
        crop: Rect,
        dest: Rect,
        shape: &Shape,
        view: &View,
        opacity: f32,
        scratch: &mut Scratch,
    ) -> Result<()> {
        let [x, y, width, height] = dest;
        let [sx, sy, sw, sh] = crop;
        if sw <= 0 || sh <= 0 {
            return Ok(());
        }
        let (w, h) = (width as usize, height as usize);
        let x0 = x.saturating_neg().max(0) as usize;
        let y0 = y.saturating_neg().max(0) as usize;
        let x1 = w.min((self.width as i32).saturating_sub(x).max(0) as usize);
        let y1 = h.min(
            ((self.pixels.len() / self.width) as i32)
                .saturating_sub(y)
                .max(0) as usize,
        );
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        let direct = sw == width
            && sh == height
            && sx >= 0
            && sy >= 0
            && sx as usize + w <= source.width
            && sy as usize + h <= source.height;
        let plain = matches!(shape, Shape::Rectangle);
        let effects = !view.effects.is_empty();
        if !direct || effects {
            scratch.columns.clear();
            scratch.columns.extend((0..w).map(|i| tap(i, sx, sw, w)));
        }
        if effects {
            scratch.tiles.resize(w * h, [0.; 4]);
            for (row, line) in scratch.tiles.chunks_exact_mut(w).enumerate() {
                let ty = tap(row, sy, sh, h);
                for (pixel, &tx) in line.iter_mut().zip(&scratch.columns) {
                    *pixel = source.sample(tx, ty);
                }
            }
            for effect in &view.effects {
                effects::apply(
                    &mut scratch.tiles,
                    w,
                    h,
                    map_effect(
                        *effect,
                        (sw as u32, sh as u32),
                        (width as u32, height as u32),
                    ),
                )?;
            }
        }
        for row in y0..y1 {
            let start = (y + row as i32) as usize * self.width + (x + x0 as i32) as usize;
            let line = &mut self.pixels[start..start + x1 - x0];
            if direct && plain && !effects && opacity == 1. {
                let offset = (sy as usize + row) * source.width + sx as usize + x0;
                for (k, dest) in line.iter_mut().enumerate() {
                    let bits = source.bits(offset + k);
                    if bits[3] == OPAQUE || dest[3] == 0 {
                        *dest = bits;
                    } else {
                        over(dest, decode(bits), 1.);
                    }
                }
                continue;
            }
            let ty = tap(row, sy, sh, h);
            for (k, dest) in line.iter_mut().enumerate() {
                let col = k + x0;
                let mut coverage = opacity;
                if !plain {
                    let visible = |u, v| {
                        inside(
                            shape,
                            col as f32 + u,
                            row as f32 + v,
                            width as f32,
                            height as f32,
                        ) as u8
                    };
                    let count = visible(0.25, 0.25)
                        + visible(0.75, 0.25)
                        + visible(0.25, 0.75)
                        + visible(0.75, 0.75);
                    if count == 0 {
                        continue;
                    }
                    coverage *= count as f32 * 0.25;
                }
                let pixel = if effects {
                    scratch.tiles[row * w + col]
                } else if direct {
                    source.at(sx + col as i32, sy + row as i32)
                } else {
                    source.sample(scratch.columns[col], ty)
                };
                over(dest, pixel, coverage);
            }
        }
        Ok(())
    }
}

struct Layers<'a> {
    layout: &'a Layout,
    slots: &'a [Slot],
    views: &'a HashMap<String, View>,
}
impl Layers<'_> {
    fn draw(
        &self,
        index: usize,
        canvas: &mut Canvas<'_>,
        scratch: &mut Scratch,
        as_fallback: bool,
    ) -> Result<()> {
        let slot = &self.slots[index];
        let layer = &self.layout.layers[index];
        let view = &self.views[&layer.name];
        let [x, y, w, h] = slot.place;
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 16 * 1024 * 1024 {
            return Err(fail(tr!(script_layout_invalid_region_size)));
        }
        let mut rendered;
        let source = if let Some(frame) = slot.picture() {
            Plane::from_frame(frame)
        } else if let Some(other) = self.layout.fallback_sources[index] {
            // A fallback references the processed layer before its final placement and opacity.
            let [_, _, ow, oh] = self.slots[other].place;
            if ow <= 0 || oh <= 0 || i64::from(ow) * i64::from(oh) > 16 * 1024 * 1024 {
                return Err(fail(tr!(script_layout_invalid_region_size)));
            }
            rendered = vec![[0; 4]; ow as usize * oh as usize];
            self.draw(
                other,
                &mut Canvas {
                    width: ow as usize,
                    pixels: &mut rendered,
                },
                scratch,
                true,
            )?;
            Plane {
                width: ow as usize,
                height: oh as usize,
                samples: Samples::Half(&rendered),
            }
        } else {
            return Ok(());
        };
        let crop = source.crop(layer, view, slot.picture.is_none())?;
        let (dest, opacity) = if as_fallback {
            ([0, 0, w, h], 1.)
        } else {
            ([x, y, w, h], view.opacity)
        };
        canvas.draw(source, crop, dest, &layer.shape, view, opacity, scratch)
    }
}

pub(super) fn compose(
    layout: &Layout,
    views: &HashMap<String, View>,
    slots: &[Slot],
    background: Encoded,
    scratch: &mut Scratch,
    rgba: &mut Vec<u16>,
) -> Result<()> {
    let layers = Layers {
        layout,
        slots,
        views,
    };
    let (width, height) = (layout.width as usize, layout.height as usize);
    rgba.resize(width * height * 4, 0);
    let mut canvas = Canvas {
        width,
        pixels: rgba.as_chunks_mut::<4>().0,
    };
    canvas.pixels.fill(background);
    for (i, layer) in layout.layers.iter().enumerate() {
        let view = &views[&layer.name];
        if view.visible && view.opacity > 0. {
            layers.draw(i, &mut canvas, scratch, false)?;
        }
    }
    Ok(())
}
