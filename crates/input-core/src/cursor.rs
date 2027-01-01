use std::{mem::size_of, ptr::null_mut, sync::Arc};
use windows_sys::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};

struct Shape {
    width: usize,
    height: usize,
    hot_x: i32,
    hot_y: i32,
    pixels: Vec<u8>,
}

impl Shape {
    // Sample the actual cursor over black and white so transparent, alpha
    // blended, and monochrome XOR pointers all retain their Windows appearance.
    fn read(handle: HCURSOR) -> Option<Self> {
        let mut info = ICONINFO::default();
        let mut mask = BITMAP::default();
        unsafe {
            if GetIconInfo(handle, &mut info) == 0 {
                return None;
            }
            let ok = GetObjectW(
                info.hbmMask,
                size_of::<BITMAP>() as i32,
                (&raw mut mask).cast(),
            );
            DeleteObject(info.hbmMask);
            if !info.hbmColor.is_null() {
                DeleteObject(info.hbmColor);
            }
            if ok == 0 {
                return None;
            }
        }
        let width = mask.bmWidth;
        let height = mask.bmHeight / if info.hbmColor.is_null() { 2 } else { 1 };
        let image = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height * 2,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = null_mut();
        let output = unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let bitmap = CreateDIBSection(dc, &image, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if bitmap.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bitmap);
            let count = width as usize * height as usize * 4;
            pixels.cast::<u8>().write_bytes(0, count);
            pixels.cast::<u8>().add(count).write_bytes(255, count);
            let drew = !old.is_null()
                && DrawIconEx(dc, 0, 0, handle, width, height, 0, null_mut(), DI_NORMAL) != 0
                && DrawIconEx(
                    dc,
                    0,
                    height,
                    handle,
                    width,
                    height,
                    0,
                    null_mut(),
                    DI_NORMAL,
                ) != 0
                && GdiFlush() != 0;
            let output =
                drew.then(|| std::slice::from_raw_parts(pixels.cast::<u8>(), count * 2).to_vec());
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            output?
        };
        Some(Self {
            width: width as usize,
            height: height as usize,
            hot_x: info.xHotspot as i32,
            hot_y: info.yHotspot as i32,
            pixels: output,
        })
    }
}

type Point = (i32, i32);

pub struct Cursor {
    shape: Arc<Shape>,
    handle: HCURSOR,
    history: Option<(Point, Point)>,
    position: Option<Point>,
    backup: Vec<u8>,
}

/// A cursor sample retains immutable pixels, never the thread's native handle.
pub struct CursorSnapshot {
    shape: Arc<Shape>,
    position: Point,
}

impl CursorSnapshot {
    /// Unscaled, unclipped cursor bounds relative to the capture origin.
    pub fn bounds(&self) -> (i32, i32, u32, u32) {
        (
            self.position.0 - self.shape.hot_x,
            self.position.1 - self.shape.hot_y,
            self.shape.width as u32,
            self.shape.height as u32,
        )
    }

    pub fn paint(&self, pixels: &mut [u8], size: (u32, u32), scale: (f32, f32), zoom: f32) {
        let position = (
            self.position.0 as f32 * scale.0,
            self.position.1 as f32 * scale.1,
        );
        self.shape.draw(
            pixels,
            size,
            position,
            (scale.0 * zoom, scale.1 * zoom),
            None,
        );
    }
}

impl Cursor {
    pub fn new() -> Option<Self> {
        let handle = unsafe { LoadCursorW(null_mut(), IDC_ARROW) };
        let shape = Shape::read(handle)?;
        Some(Self {
            shape: Arc::new(shape),
            handle,
            history: None,
            position: None,
            backup: Vec::new(),
        })
    }

    pub fn reset(&mut self) {
        self.history = None;
        self.position = None;
    }

    pub fn sample(&mut self, clicked: bool) -> bool {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetCursorInfo(&mut info) } == 0 || info.flags != CURSOR_SHOWING {
            self.history = None;
            return self.position.take().is_some();
        }
        unsafe { GetPhysicalCursorPos(&mut info.ptScreenPos) };
        let changed = self.handle != info.hCursor;
        if changed {
            if let Some(shape) = Shape::read(info.hCursor) {
                self.handle = info.hCursor;
                self.shape = Arc::new(shape);
            }
            self.history = None;
        }
        let p = (info.ptScreenPos.x, info.ptScreenPos.y);
        let (older, last) = self.history.unwrap_or((p, p));
        self.history = Some((last, p));
        let position = if clicked || p == last || older == last {
            p
        } else {
            (smooth(older.0, last.0, p.0), smooth(older.1, last.1, p.1))
        };
        self.position.replace(position) != Some(position) || changed
    }

    pub fn snapshot(&self, origin: Point, size: (u32, u32)) -> Option<CursorSnapshot> {
        let (x, y) = self.position?;
        let position = (x - origin.0, y - origin.1);
        let left = position.0 - self.shape.hot_x;
        let top = position.1 - self.shape.hot_y;
        if left >= size.0 as i32
            || top >= size.1 as i32
            || left + self.shape.width as i32 <= 0
            || top + self.shape.height as i32 <= 0
        {
            return None;
        }
        Some(CursorSnapshot {
            position,
            shape: self.shape.clone(),
        })
    }

    /// Patch only the cursor footprint. Native writers borrow the source frame,
    /// so restore the original pixels afterwards without cloning the screen.
    pub fn paint<T>(
        &mut self,
        rgba: &mut Vec<u8>,
        size: (u32, u32),
        origin: Point,
        scale: (f32, f32),
        restore: bool,
        write: impl FnOnce(&mut Vec<u8>) -> T,
    ) -> T {
        let Some((x, y)) = self.position else {
            return write(rgba);
        };
        let position = (
            (x - origin.0) as f32 * scale.0,
            (y - origin.1) as f32 * scale.1,
        );
        self.backup.clear();
        let region = self.shape.draw(
            rgba,
            size,
            position,
            scale,
            restore.then_some(&mut self.backup),
        );
        let result = write(rgba);
        if let Some((offset, count)) = region.filter(|_| restore) {
            for (row, original) in rgba[offset..]
                .chunks_mut(size.0 as usize * 4)
                .zip(self.backup.chunks_exact(count))
            {
                row[..count].copy_from_slice(original);
            }
        }
        result
    }
}

impl Shape {
    fn draw(
        &self,
        rgba: &mut [u8],
        size: (u32, u32),
        position: (f32, f32),
        scale: (f32, f32),
        mut backup: Option<&mut Vec<u8>>,
    ) -> Option<(usize, usize)> {
        let shape = self;
        let (sx, sy) = scale;
        let px = (position.0 - shape.hot_x as f32 * sx).round() as i32;
        let py = (position.1 - shape.hot_y as f32 * sy).round() as i32;
        let (width, height) = (size.0 as i32, size.1 as i32);
        let left = px.max(0);
        let top = py.max(0);
        let right = width.min(px + (shape.width as f32 * sx).ceil() as i32);
        let bottom = height.min(py + (shape.height as f32 * sy).ceil() as i32);
        if left >= right || top >= bottom {
            return None;
        }
        let offset = |y: i32| (y as usize * width as usize + left as usize) * 4;
        let count = (right - left) as usize * 4;
        let white = shape.width * shape.height * 4;
        for y in top..bottom {
            let row = &mut rgba[offset(y)..][..count];
            if let Some(original) = backup.as_mut() {
                original.extend_from_slice(row);
            }
            let source_y = (((y - py) as f32 / sy) as usize).min(shape.height - 1);
            for (x, pixel) in (left..right).zip(row.chunks_exact_mut(4)) {
                let source_x = (((x - px) as f32 / sx) as usize).min(shape.width - 1);
                let src = (source_y * shape.width + source_x) * 4;
                // HDR compositing starts from a straight-alpha overlay. The
                // difference between white and black samples is transmittance.
                if pixel[3] != 255 {
                    let black = &shape.pixels[src..src + 3];
                    let white = &shape.pixels[white + src..white + src + 3];
                    let trans = (0..3)
                        .map(|i| u32::from(white[i].saturating_sub(black[i])))
                        .fold(255, u32::min);
                    if trans == 255 {
                        continue;
                    }
                    let alpha = u32::from(pixel[3]);
                    let result = 255 - trans + (trans * alpha + 127) / 255;
                    for (c, target) in pixel[..3].iter_mut().enumerate() {
                        let lo = u32::from(black[2 - c]);
                        let hi = u32::from(white[2 - c]);
                        let value = u32::from(*target);
                        let opaque = (lo * (255 - value) + hi * value + 127) / 255;
                        *target = ((lo * (255 - alpha) + opaque * alpha + result / 2) / result)
                            .min(255) as u8;
                    }
                    pixel[3] = result as u8;
                    continue;
                }
                for (c, target) in pixel[..3].iter_mut().enumerate() {
                    let lo = u32::from(shape.pixels[src + 2 - c]);
                    let hi = u32::from(shape.pixels[white + src + 2 - c]);
                    let value = u32::from(*target);
                    *target = ((lo * (255 - value) + hi * value + 127) / 255) as u8;
                }
            }
        }
        Some((offset(top), count))
    }
}

// Dampen isolated velocity changes. Constant-velocity motion has zero lag,
// and the pointer cannot drift more than three source pixels.
fn smooth(older: i32, last: i32, now: i32) -> i32 {
    let acceleration = (now - last) - (last - older);
    now - (acceleration / 4).clamp(-3, 3)
}

#[cfg(test)]
#[test]
fn cursor_preserves_alpha_on_transparent_feedback_layers() {
    let shape = Shape {
        width: 2,
        height: 1,
        hot_x: 0,
        hot_y: 0,
        // Half-opaque red, followed by a transparent pixel, on black and white.
        pixels: vec![
            0, 0, 128, 255, 0, 0, 0, 255, 127, 127, 255, 255, 255, 255, 255, 255,
        ],
    };
    let mut layer = [0; 8];
    shape.draw(&mut layer, (2, 1), (0., 0.), (1., 1.), None);
    assert_eq!(layer, [255, 0, 0, 128, 0, 0, 0, 0]);
}

#[cfg(test)]
#[test]
fn clipped_xor_cursor_restores_the_borrowed_frame() {
    let mut cursor = Cursor {
        shape: Arc::new(Shape {
            width: 2,
            height: 1,
            hot_x: 1,
            hot_y: 0,
            // The left pixel is outside the region, the right pixel is XOR white.
            pixels: vec![0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 255],
        }),
        handle: null_mut(),
        history: None,
        position: Some((-100, 3)),
        backup: Vec::new(),
    };
    let mut frame = vec![15, 70, 255, 255, 80, 90, 24, 255];
    let snapshot = cursor.snapshot((-100, 3), (2, 1)).unwrap();
    assert_eq!(snapshot.bounds(), (-1, 0, 2, 1));
    cursor.paint(&mut frame, (2, 1), (-100, 3), (1., 1.), true, |visible| {
        assert_eq!(visible.as_slice(), &[240, 185, 0, 255, 80, 90, 24, 255]);
    });
    assert_eq!(frame, [15, 70, 255, 255, 80, 90, 24, 255]);
}
