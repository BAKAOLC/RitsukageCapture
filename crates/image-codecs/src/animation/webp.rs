use crate::{encoder_error, CodecError, DiffRect};
use image_webp::{ColorType, EncoderParams, WebPEncoder};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_locale::tr;
use std::io::{Seek, SeekFrom, Write};

pub(super) struct Writer<W> {
    output: W,
    encoded: Vec<u8>,
    riff_size: u64,
    params: EncoderParams,
}

impl<W: Write + Seek> Writer<W> {
    pub fn new(
        mut output: W,
        geometry: FrameGeometry,
        loops: u16,
        quality: u8,
    ) -> Result<Self, CodecError> {
        // A key frame must fit into a single VP8 or VP8L image.
        let max_side = if quality == 100 { 16384 } else { 16383 };
        if geometry.width.max(geometry.height) > max_side {
            return Err(CodecError::InvalidDimensions);
        }
        let mut header =
            *b"RIFF\0\0\0\0WEBPVP8X\x0a\0\0\0\x12\0\0\0\0\0\0\0\0\0ANIM\x06\0\0\0\0\0\0\0\0\0";
        header[24..27].copy_from_slice(&(geometry.width - 1).to_le_bytes()[..3]);
        header[27..30].copy_from_slice(&(geometry.height - 1).to_le_bytes()[..3]);
        header[42..44].copy_from_slice(&loops.to_le_bytes());
        output.write_all(&header).map_err(encoder_error)?;
        let mut params = EncoderParams::default();
        params.use_lossy = quality < 100;
        params.lossy_quality = quality;
        Ok(Self {
            output,
            encoded: vec![],
            riff_size: header.len() as u64 - 8,
            params,
        })
    }

    pub fn write(&mut self, rect: DiffRect, pixels: &[u8], mut ms: u64) -> Result<(), CodecError> {
        self.encoded.clear();
        let mut encoder = WebPEncoder::new(&mut self.encoded);
        encoder.set_params(self.params.clone());
        encoder
            .encode(pixels, rect.width, rect.height, ColorType::Rgba8)
            .map_err(encoder_error)?;
        // Strip the standalone RIFF wrapper. Lossy RGBA has an additional VP8X
        // header before ALPH and VP8, lossless starts with VP8L directly.
        let start = if self.encoded[12..16] == *b"VP8X" {
            30
        } else {
            12
        };
        let payload = &self.encoded[start..];
        let mut header = [0; 24];
        header[..4].copy_from_slice(b"ANMF");
        header[4..8].copy_from_slice(&(payload.len() as u32 + 16).to_le_bytes());
        header[8..11].copy_from_slice(&(rect.left / 2).to_le_bytes()[..3]);
        header[11..14].copy_from_slice(&(rect.top / 2).to_le_bytes()[..3]);
        header[14..17].copy_from_slice(&(rect.width - 1).to_le_bytes()[..3]);
        header[17..20].copy_from_slice(&(rect.height - 1).to_le_bytes()[..3]);
        header[23] = 2; // Replace the changed rectangle including transparent pixels.
        while ms > 0 {
            let part = ms.min(0xffffff);
            header[20..23].copy_from_slice(&part.to_le_bytes()[..3]);
            self.riff_size += (header.len() + payload.len()) as u64;
            if self.riff_size + 8 > u64::from(u32::MAX) {
                return Err(encoder_error(tr!(webp_riff_size_limit)));
            }
            self.output.write_all(&header).map_err(encoder_error)?;
            self.output.write_all(payload).map_err(encoder_error)?;
            ms -= part;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<W, CodecError> {
        self.output
            .seek(SeekFrom::Start(4))
            .map_err(encoder_error)?;
        self.output
            .write_all(&(self.riff_size as u32).to_le_bytes())
            .map_err(encoder_error)?;
        self.output.seek(SeekFrom::End(0)).map_err(encoder_error)?;
        Ok(self.output)
    }
}
