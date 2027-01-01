use super::*;
use ritsukage_settings_core::storage::{SaveProfile, SizeMode};
use std::io::Write;

pub(crate) fn output_size(
    source: (u32, u32),
    profile: &SaveProfile,
    scale: f64,
) -> Result<(u32, u32), String> {
    if profile.output_size.mode == SizeMode::Original && scale == 1. {
        // A streamed capture can be larger than the in-memory image limit.
        Ok(source)
    } else {
        profile.output_size.resolve(source, scale)
    }
}

pub(crate) fn sample(i: u32, from: u32, to: u32) -> u32 {
    if from == to {
        return i;
    }
    ((u64::from(i) * 2 + 1) * u64::from(from) / (u64::from(to) * 2)) as u32
}

// Use the same pixel centers as the screenshot HDR resizer, including when
// the paired SDR output is requested. Only one scaled row is retained.
pub(crate) fn rows<const N: usize>(
    capture: &ScrollCapture,
    size: (u32, u32),
    cancelled: &AtomicBool,
    send: &mut dyn FnMut(&[u8], u32) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let (w, h) = (capture.width() as u32, capture.height() as u32);
    let (mut y, mut target_y) = (0, 0);
    let mut scaled = Vec::new();
    let row = |raw: &[u8]| {
        if cancelled.load(Ordering::Relaxed) {
            return Err(std::io::Error::other(tr!(scroll_capture_save_canceled)));
        }
        if target_y < size.1 && sample(target_y, h, size.1) == y {
            let output = if size.0 == w {
                raw
            } else {
                scaled.clear();
                for x in 0..size.0 {
                    let index = sample(x, w, size.0) as usize * N;
                    scaled.extend_from_slice(&raw[index..index + N]);
                }
                &scaled
            };
            while target_y < size.1 && sample(target_y, h, size.1) == y {
                send(output, y)?;
                target_y += 1;
            }
        }
        y += 1;
        Ok(())
    };
    if N == 6 {
        capture.visit_hdr_rows(row)
    } else {
        capture.visit_sdr_rows(row)
    }
}

pub(crate) fn write_sdr(
    size: (u32, u32),
    capture: &ScrollCapture,
    out: impl Write,
    cancelled: &AtomicBool,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut encoder = png::Encoder::new(out, size.0, size.1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header()?;
    let mut stream = writer.stream_writer_with_size(64 * 1024)?;
    rows::<4>(capture, size, cancelled, &mut |row, _| {
        stream.write_all(row)
    })?;
    stream.finish()?;
    writer.finish()?;
    Ok(())
}
