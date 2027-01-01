use super::*;
use half::f16;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT;

/// Full-precision still frames for repeated captures such as scrolling.
/// Keep the D3D session and cropped readback texture for the whole job.
pub struct HdrImageSource {
    session: CaptureSession,
    white_scale: f32,
}

impl HdrImageSource {
    pub fn open(target: Target) -> Result<Self, CaptureError> {
        // The scroll worker samples about once every 90 ms.
        Self::open_with_fps(target, 12)
    }

    pub fn open_with_fps(target: Target, fps: u32) -> Result<Self, CaptureError> {
        Self::create(target, Some(fps))?.ok_or_else(hdr_unavailable)
    }

    fn create(target: Target, fps: Option<u32>) -> Result<Option<Self>, CaptureError> {
        let _dpi = DpiScope::enter();
        let Some((item, adapter, white_scale)) = hdr::plan(&target.resolve()?, target.region)?
        else {
            return Ok(None);
        };
        let session = CaptureSession::start(
            item,
            target.cursor,
            fps,
            Some(&adapter),
            DirectXPixelFormat::R16G16B16A16Float,
            |device, area| {
                CaptureSession::staging_texture(device, area, DXGI_FORMAT_R16G16B16A16_FLOAT)
            },
        )?;
        Ok(Some(Self {
            session,
            white_scale,
        }))
    }

    /// A static source can time out without a new image.
    pub fn next(&self, timeout: Duration) -> Result<Option<HdrSnapshot>, CaptureError> {
        let session = &self.session;
        let Bounds { width, height, .. } = session.area;
        session.with_frame(timeout, |texture, bounds| {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut desc) };
            if desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT {
                return Err(error(tr!(hdr_capture_no_frame)));
            }
            let mut pixels = Pixels::new(width, height);
            let context = &session.context;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                context.CopySubresourceRegion(
                    &session.staging,
                    0,
                    0,
                    0,
                    0,
                    texture,
                    0,
                    Some(bounds),
                );
                context
                    .Map(&session.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(error)?;
                for y in 0..height as usize {
                    let ptr = mapped
                        .pData
                        .cast::<[u8; 8]>()
                        .byte_add(y * mapped.RowPitch as usize);
                    let row = std::slice::from_raw_parts(ptr, width as usize);
                    if session.window {
                        pixels.window_row(row);
                    } else {
                        pixels.opaque_row(row);
                    }
                }
                context.Unmap(&session.staging, 0);
            }
            let image = HdrImage::new(width, height, pixels.rgb, 80.)
                .with_sdr_white(80. / self.white_scale);
            Ok((image, pixels.alpha))
        })
    }
}

/// A one-shot screenshot needs only one WGC surface.
pub(crate) fn snapshot_hdr(target: Target) -> Result<Option<HdrSnapshot>, CaptureError> {
    let Some(source) = HdrImageSource::create(target, None)? else {
        return Ok(None);
    };
    source
        .next(Duration::from_secs(3))?
        .ok_or_else(|| error(tr!(hdr_capture_no_frame)))
        .map(Some)
}

struct Pixels {
    rgb: Vec<u8>,
    alpha: Option<Vec<u8>>,
}

impl Pixels {
    fn new(width: u32, height: u32) -> Self {
        Self {
            rgb: Vec::with_capacity(width as usize * height as usize * 6),
            alpha: None,
        }
    }

    fn opaque_row(&mut self, row: &[[u8; 8]]) {
        let start = self.rgb.len();
        let len = row.len() * 6;
        let bytes = &mut self.rgb.spare_capacity_mut()[..len];
        #[cfg(target_arch = "x86_64")]
        let done = if row.len() >= 4 && std::is_x86_feature_detected!("ssse3") {
            unsafe { pack_ssse3(row, bytes) }
        } else {
            0
        };
        #[cfg(not(target_arch = "x86_64"))]
        let done = 0;
        for (pixel, dest) in row[done..]
            .iter()
            .zip(bytes[done * 6..].chunks_exact_mut(6))
        {
            for (value, &source) in dest.iter_mut().zip(pixel) {
                value.write(source);
            }
        }
        // The vector and scalar loops cover all RGB bytes exactly once.
        unsafe { self.rgb.set_len(start + len) };
    }

    // WGC window RGB is premultiplied in linear light. The editor and PNG
    // writer accept straight RGB and a separate, optional coverage plane.
    fn window_row(&mut self, row: &[[u8; 8]]) {
        let mut run = 0;
        for (i, pixel) in row.iter().enumerate() {
            if pixel[6..8] == [0, 0x3c] {
                continue;
            }
            self.opaque_row(&row[run..i]);
            let before = self.rgb.len() / 6;
            let mask = self
                .alpha
                .get_or_insert_with(|| Vec::with_capacity(self.rgb.capacity() / 6));
            mask.resize(before, 255);
            let a = f16::from_le_bytes([pixel[6], pixel[7]])
                .to_f32()
                .clamp(0., 1.);
            let coverage = (a * 255.).round() as u8;
            mask.push(coverage);
            if coverage == 0 {
                self.rgb.extend_from_slice(&[0; 6]);
            } else {
                for &[lo, hi] in pixel[..6].as_chunks::<2>().0 {
                    let value = f16::from_le_bytes([lo, hi]).to_f32() / a;
                    self.rgb
                        .extend_from_slice(&f16::from_f32(value).to_le_bytes());
                }
            }
            run = i + 1;
        }
        self.opaque_row(&row[run..]);
        if let Some(mask) = &mut self.alpha {
            mask.resize(self.rgb.len() / 6, 255);
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn pack_ssse3(row: &[[u8; 8]], output: &mut [std::mem::MaybeUninit<u8>]) -> usize {
    use std::arch::x86_64::*;
    let keep_rgb = _mm_setr_epi8(0, 1, 2, 3, 4, 5, 8, 9, 10, 11, 12, 13, -1, -1, -1, -1);
    let blocks = row.as_chunks::<4>().0;
    for (src, dst) in blocks.iter().zip(output.as_chunks_mut::<24>().0) {
        // Two 16-byte loads yield four RGB triplets. Never write into the
        // next block or the driver-specific padding at the end of a row.
        unsafe {
            let lo = _mm_shuffle_epi8(_mm_loadu_si128(src.as_ptr().cast()), keep_rgb);
            let hi = _mm_shuffle_epi8(_mm_loadu_si128(src.as_ptr().add(2).cast()), keep_rgb);
            _mm_storeu_si128(
                dst.as_mut_ptr().cast(),
                _mm_or_si128(lo, _mm_slli_si128(hi, 12)),
            );
            _mm_storel_epi64(dst.as_mut_ptr().add(16).cast(), _mm_srli_si128(hi, 4));
        }
    }
    blocks.len() * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_highlights_and_straight_alpha_across_rows() {
        let mut pixels = Pixels::new(7, 2);
        let opaque = std::array::from_fn::<_, 7, _>(|i| [i as u8, 0x40, 0, 0xb8, 0, 0x38, 0, 0x3c]);
        pixels.window_row(&opaque);
        assert!(pixels.alpha.is_none());
        let mut next = opaque;
        next[1] = [0, 0x3c, 0, 0xb4, 0, 0x34, 0, 0x38];
        next[2][7] = 0;
        pixels.window_row(&next);
        let raw = pixels.rgb.as_chunks::<6>().0;
        for (i, pixel) in raw[..7].iter().enumerate() {
            assert_eq!(pixel, &opaque[i][..6]);
        }
        assert_eq!(raw[8], [0, 0x40, 0, 0xb8, 0, 0x38]);
        assert_eq!(raw[9], [0; 6]);
        assert_eq!(&raw[10..], &raw[3..7]);
        let alpha = pixels.alpha.unwrap();
        assert_eq!(&alpha[..8], &[255; 8]);
        assert_eq!(&alpha[8..], &[128, 0, 255, 255, 255, 255]);
    }
}
