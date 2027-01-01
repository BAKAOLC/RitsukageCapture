use crate::selection::{
    self,
    ink::{self, Mark, Tool},
    HdrPin,
};
use egui::{vec2, Context, Pos2, Rect};
use image::RgbaImage;
use ritsukage_desktop::HdrImage;
use std::{
    io::{self, Read, Write},
    path::Path,
    sync::Arc,
};

pub(super) struct Source {
    original: Arc<HdrPin>,
    before_tone: Option<Arc<HdrPin>>,
    base: Arc<HdrPin>,
    current: Arc<HdrPin>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Record {
    white: [f32; 2],
    tone: u8,
    both: bool,
    original: bool,
}

fn mask(pixels: &[u8]) -> Option<Vec<u8>> {
    let alpha = pixels.chunks_exact(4).map(|p| p[3]);
    alpha.clone().any(|v| v != 255).then(|| alpha.collect())
}
fn new_image(source: &HdrImage, w: u32, h: u32, data: Vec<u8>) -> HdrImage {
    HdrImage::new(w, h, data, source.reference_white_nits()).with_sdr_white(source.sdr_white_nits())
}
fn frame(source: &HdrPin, image: HdrImage, alpha: Option<Vec<u8>>) -> Arc<HdrPin> {
    Arc::new(HdrPin {
        image,
        alpha,
        tone: source.tone,
        both: source.both,
    })
}
fn same(a: &HdrPin, b: &HdrPin) -> bool {
    a.image.reference_white_nits() == b.image.reference_white_nits()
        && a.image.sdr_white_nits() == b.image.sdr_white_nits()
        && a.alpha == b.alpha
        && a.image.as_bytes() == b.image.as_bytes()
}

impl Source {
    pub(super) fn new(pin: HdrPin) -> Self {
        let original = Arc::new(pin);
        Self {
            base: original.clone(),
            before_tone: None,
            current: original.clone(),
            original,
        }
    }
    pub(super) fn matches(&self, other: &Self) -> bool {
        same(&self.current, &other.current)
    }
    pub(super) fn record(&self) -> Record {
        let image = &self.current.image;
        Record {
            white: [image.reference_white_nits(), image.sdr_white_nits()],
            tone: self.current.tone,
            both: self.current.both,
            original: !Arc::ptr_eq(&self.current, &self.original),
        }
    }
    pub(super) fn bytes(&self) -> usize {
        let size =
            |pin: &HdrPin| pin.image.as_bytes().len() + pin.alpha.as_ref().map_or(0, Vec::len);
        let mut bytes = size(&self.current);
        if !Arc::ptr_eq(&self.current, &self.original) {
            bytes += size(&self.original);
        }
        if !Arc::ptr_eq(&self.base, &self.original) && !Arc::ptr_eq(&self.base, &self.current) {
            bytes += size(&self.base);
        }
        bytes
    }
    pub(super) fn write(&self, out: &mut impl Write) -> io::Result<()> {
        let mut bytes = Vec::new();
        let mut store = |pin: &HdrPin| -> io::Result<()> {
            bytes.clear();
            selection::encode_hdr(&pin.image, pin.alpha.as_deref(), &mut bytes)
                .map_err(io::Error::other)?;
            out.write_all(&(bytes.len() as u64).to_le_bytes())?;
            out.write_all(&bytes)
        };
        store(&self.current)?;
        if !Arc::ptr_eq(&self.current, &self.original) {
            store(&self.original)?;
        }
        Ok(())
    }
    pub(super) fn output(
        &self,
        original: bool,
        hide_marks: bool,
        crop: Option<[u32; 4]>,
        size: Option<(u32, u32)>,
        opacity: u8,
    ) -> Arc<HdrPin> {
        if original {
            return self.original.clone();
        }
        let mut source = if hide_marks {
            self.base.clone()
        } else {
            self.current.clone()
        };
        if let Some([x, y, w, h]) = crop {
            let image = source
                .image
                .crop(x, y, w, h)
                .expect("pin crop is bounded by the displayed frame");
            let alpha = source.alpha.as_ref().map(|mask| {
                let mut data = Vec::with_capacity(w as usize * h as usize);
                for row in y..y + h {
                    let start = row as usize * source.image.width() as usize + x as usize;
                    data.extend_from_slice(&mask[start..start + w as usize]);
                }
                data
            });
            source = frame(&source, image, alpha);
        }
        if let Some(size) = size.filter(|v| *v != (source.image.width(), source.image.height())) {
            let (image, alpha) =
                selection::resize_hdr(&source.image, source.alpha.as_deref(), size);
            source = frame(&source, image, alpha);
        }
        if opacity < 100 {
            let pin = Arc::make_mut(&mut source);
            let count = pin.image.width() as usize * pin.image.height() as usize;
            let alpha = pin.alpha.get_or_insert_with(|| vec![255; count]);
            for a in alpha {
                *a = ((u16::from(*a) * u16::from(opacity) + 50) / 100) as u8;
            }
        }
        source
    }
    pub(super) fn transform(&mut self, op: u8, tone: super::content::Tone) -> RgbaImage {
        if op < 5 {
            self.before_tone = None;
        } else if let Some(pin) = self.before_tone.take() {
            self.current = pin;
        }
        if op == 0 {
            self.current = self.original.clone();
        } else if op < 5 || tone != super::content::Tone::default() {
            if op >= 5 {
                self.before_tone = Some(self.current.clone());
            }
            let pin = &self.current;
            let src = &pin.image;
            let (w, h) = (src.width(), src.height());
            let (width, height) = if matches!(op, 1 | 2) { (h, w) } else { (w, h) };
            let pixels = src.as_bytes().as_chunks::<6>().0;
            let mut raw = Vec::with_capacity(src.as_bytes().len());
            let mut alpha = pin.alpha.as_ref().map(|a| Vec::with_capacity(a.len()));
            for y in 0..height {
                for x in 0..width {
                    let (sx, sy) = match op {
                        1 => (y, h - 1 - x),
                        2 => (w - 1 - y, x),
                        3 => (w - 1 - x, y),
                        4 => (x, h - 1 - y),
                        _ => (x, y),
                    };
                    let i = sy as usize * w as usize + sx as usize;
                    if let (Some(mask), Some(out)) = (&pin.alpha, &mut alpha) {
                        out.push(mask[i]);
                    }
                    let value = &pixels[i];
                    if op < 5 {
                        raw.extend_from_slice(value);
                        continue;
                    }
                    let channels = [0, 2, 4]
                        .map(|k| half::f16::from_le_bytes([value[k], value[k + 1]]).to_f32());
                    let white = src.sdr_white_nits() / src.reference_white_nits();
                    for c in tone.rgb(channels, white) {
                        raw.extend_from_slice(
                            &half::f16::from_f32(c.clamp(-65504., 65504.)).to_le_bytes(),
                        );
                    }
                }
            }
            self.current = frame(pin, new_image(src, width, height, raw), alpha);
        }
        self.base = self.current.clone();
        self.current.preview()
    }
    pub(super) fn paint(&mut self, ctx: &Context, marks: &[Mark], pixels: &[u8]) {
        self.before_tone = None;
        if marks.is_empty() {
            self.current = self.base.clone();
            return;
        }
        let source = &self.base;
        let hdr = &source.image;
        let original = source.preview();
        let (w, h) = original.dimensions();
        let area = Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32));
        let mut changed = ink::paint_coverage(ctx, &original, area, marks);
        for mark in marks.iter().filter(|m| {
            matches!(
                m.tool,
                Tool::Mosaic | Tool::Blur | Tool::SmartErase | Tool::Magnify
            )
        }) {
            let rect = Rect::from_points(&mark.points).round().intersect(area);
            if !rect.is_positive() {
                continue;
            }
            let mask = changed.get_or_insert_with(|| vec![false; w as usize * h as usize]);
            for y in rect.top() as usize..rect.bottom() as usize {
                let row = y * w as usize;
                mask[row + rect.left() as usize..row + rect.right() as usize].fill(true);
            }
        }
        let table = selection::pin_hdr_paint_table(hdr);
        let mut raw = hdr.as_bytes().to_vec();
        for (i, (rgba, old)) in pixels.chunks_exact(4).zip(original.pixels()).enumerate() {
            if rgba[3] == 0 {
                raw[i * 6..i * 6 + 6].fill(0);
            } else if rgba[..3] != old.0[..3] || changed.as_ref().is_some_and(|m| m[i]) {
                for (bytes, &v) in raw[i * 6..i * 6 + 6].chunks_exact_mut(2).zip(rgba) {
                    bytes.copy_from_slice(&table[v as usize]);
                }
            }
        }
        self.current = frame(source, new_image(hdr, w, h, raw), mask(pixels));
    }
}

impl Record {
    pub(super) fn read(
        self,
        input: &mut impl Read,
    ) -> io::Result<(Source, RgbaImage, Option<RgbaImage>)> {
        let mut bytes = Vec::new();
        let mut read = || -> io::Result<(Arc<HdrPin>, RgbaImage)> {
            let invalid = || io::Error::from(io::ErrorKind::InvalidData);
            let mut length = [0; 8];
            input.read_exact(&mut length)?;
            let len = u64::from_le_bytes(length);
            bytes.clear();
            if (&mut *input).take(len).read_to_end(&mut bytes)? as u64 != len {
                return Err(invalid());
            }
            let snapshot =
                selection::decode_hdr(&bytes, self.white, self.tone).ok_or_else(invalid)?;
            let source = HdrPin {
                image: snapshot.hdr.ok_or_else(invalid)?,
                alpha: mask(&snapshot.preview),
                tone: self.tone,
                both: self.both,
            };
            Ok((Arc::new(source), snapshot.preview))
        };
        let (current, preview) = read()?;
        let (original, original_preview) = if self.original {
            let (pin, image) = read()?;
            (pin, Some(image))
        } else {
            (current.clone(), None)
        };
        Ok((
            Source {
                base: current.clone(),
                before_tone: None,
                current,
                original,
            },
            preview,
            original_preview,
        ))
    }
}

pub(super) fn open(path: &Path, settings: (u8, bool)) -> Result<Option<HdrPin>, String> {
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return Ok(None);
    }
    Ok(ritsukage_image_codecs::open_hdr_png(path)
        .map_err(|e| e.to_string())?
        .map(|png| from_png(png, settings)))
}
fn from_png(png: ritsukage_image_codecs::HdrPng, settings: (u8, bool)) -> HdrPin {
    HdrPin {
        image: HdrImage::new(png.width, png.height, png.rgb, 80.),
        alpha: png.alpha,
        tone: settings.0,
        both: settings.1,
    }
}

#[cfg(windows)]
fn clipboard_png() -> Option<Vec<u8>> {
    use windows_sys::Win32::System::{DataExchange::*, Memory::*};
    unsafe {
        let format = [windows_sys::w!("PNG"), windows_sys::w!("image/png")]
            .into_iter()
            .map(|name| RegisterClipboardFormatW(name))
            .find(|&f| f != 0 && IsClipboardFormatAvailable(f) != 0)?;
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let block = GetClipboardData(format);
        let png = if block.is_null() {
            None
        } else {
            let size = GlobalSize(block);
            let ptr = GlobalLock(block).cast::<u8>();
            if ptr.is_null() {
                None
            } else {
                let bytes = std::slice::from_raw_parts(ptr, size).to_owned();
                GlobalUnlock(block);
                Some(bytes)
            }
        };
        CloseClipboard();
        png
    }
}

#[cfg(target_os = "macos")]
fn clipboard_png() -> Option<Vec<u8>> {
    use std::ffi::c_char;
    #[link(name = "objc")]
    extern "C" {
        fn objc_getClass(name: *const c_char) -> usize;
        fn sel_registerName(name: *const c_char) -> usize;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> usize;
        fn objc_autoreleasePoolPop(pool: usize);
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            allocator: usize,
            bytes: *const c_char,
            encoding: u32,
        ) -> usize;
        fn CFDataGetLength(data: usize) -> isize;
        fn CFDataGetBytePtr(data: usize) -> *const u8;
        fn CFRelease(value: *const std::ffi::c_void);
    }
    unsafe {
        let pool = objc_autoreleasePoolPush();
        let send: unsafe extern "C" fn(usize, usize) -> usize =
            std::mem::transmute(objc_msgSend as *const ());
        let send_arg: unsafe extern "C" fn(usize, usize, usize) -> usize =
            std::mem::transmute(objc_msgSend as *const ());
        let board = send(
            objc_getClass(c"NSPasteboard".as_ptr()),
            sel_registerName(c"generalPasteboard".as_ptr()),
        );
        let format = CFStringCreateWithCString(0, c"public.png".as_ptr(), 0x08000100);
        let data = send_arg(board, sel_registerName(c"dataForType:".as_ptr()), format);
        CFRelease(format as *const std::ffi::c_void);
        let bytes = if data != 0 && CFDataGetLength(data) > 0 {
            Some(
                std::slice::from_raw_parts(CFDataGetBytePtr(data), CFDataGetLength(data) as usize)
                    .to_owned(),
            )
        } else {
            None
        };
        objc_autoreleasePoolPop(pool);
        bytes
    }
}
#[cfg(any(windows, target_os = "macos"))]
pub(super) fn clipboard(settings: (u8, bool)) -> Option<HdrPin> {
    let data = clipboard_png()?;
    ritsukage_image_codecs::decode_hdr_png(&data)
        .ok()
        .flatten()
        .map(|png| from_png(png, settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pins::content::Content;

    fn sample() -> HdrPin {
        let rgb = [-0.125, 2., 8.].map(|v| half::f16::from_f32(v).to_le_bytes());
        HdrPin {
            image: HdrImage::new(3, 2, rgb.as_flattened().repeat(6), 80.).with_sdr_white(200.),
            alpha: Some(vec![0, 32, 64, 128, 200, 255]),
            tone: 1,
            both: true,
        }
    }
    #[test]
    fn brightness_is_relative_to_sdr_white_and_reversible() {
        let Content::Pixels(mut p) = Content::hdr(sample()) else {
            unreachable!()
        };
        p.transform(7);
        let adjusted = p.hdr_output().unwrap();
        let pixel = &adjusted.image.as_bytes()[..6];
        let rgb = [0, 2, 4].map(|i| half::f16::from_le_bytes([pixel[i], pixel[i + 1]]).to_f32());
        assert_eq!(rgb, [0.125, 2.25, 8.25]);
        assert_eq!(adjusted.alpha, sample().alpha);
        p.transform(8);
        assert!(same(&p.hdr_output().unwrap(), &sample()));
    }
    #[test]
    fn session_keeps_original_linear_pixels_and_transformed_alpha() {
        let mut content = Content::hdr(sample());
        let Content::Pixels(p) = &mut content else {
            unreachable!()
        };
        p.transform(1);
        let mut bytes = Vec::new();
        content.write_frames(&mut bytes).unwrap();
        let restored = content.describe().load(&mut bytes.as_slice()).unwrap();
        let Content::Pixels(mut p) = restored else {
            unreachable!()
        };
        let current = p.hdr_output().unwrap();
        assert_eq!((current.image.width(), current.image.height()), (2, 3));
        assert_eq!(
            current.alpha.as_deref(),
            Some([128, 0, 200, 32, 255, 64].as_slice())
        );
        assert_eq!(current.image.sdr_white_nits(), 200.);
        assert!(current.both);
        assert_eq!(current.tone, 1);
        p.output_original = true;
        assert!(same(&p.hdr_output().unwrap(), &sample()));
    }
    #[test]
    fn visible_output_resizes_mask_and_scales_opacity_without_changing_source() {
        let source = Source::new(sample());
        let out = source.output(false, false, Some([0, 1, 2, 1]), Some((4, 1)), 50);
        assert_eq!(out.alpha.as_deref(), Some([64, 64, 100, 100].as_slice()));
        assert!(same(&source.original, &sample()));
    }
    #[test]
    fn redaction_replaces_highlights_even_when_sdr_pixels_look_the_same() {
        let mut source = Source::new(sample());
        let mark = Mark {
            options: (&ritsukage_settings_core::AnnotationSettings::default()).into(),
            tool: Tool::Mosaic,
            points: vec![egui::pos2(1., 0.), egui::pos2(2., 1.)],
            width: 5.,
            color: egui::Color32::BLACK,
            fill: false,
            text: String::new(),
        };
        let preview = source.current.preview();
        source.paint(&Context::default(), &[mark], preview.as_raw());
        assert_ne!(
            &source.current.image.as_bytes()[6..12],
            &source.original.image.as_bytes()[6..12]
        );
        assert_eq!(
            &source.current.image.as_bytes()[12..],
            &source.original.image.as_bytes()[12..]
        );
    }
}
