use crate::{encoder_error, CodecError, DiffRect};
use gif::{DisposalMethod, Encoder, Repeat};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_timeline_core::GifQuantizer;
use std::io::Write;

pub(super) struct Writer<W: Write> {
    palette: super::palette::Palette,
    encoder: Encoder<W>,
    quantizer: GifQuantizer,
    quality: u8,
}

impl<W: Write> Writer<W> {
    pub fn new(
        output: W,
        geometry: FrameGeometry,
        loops: u16,
        quality: u8,
    ) -> Result<Self, CodecError> {
        let width = geometry
            .width
            .try_into()
            .map_err(|_| CodecError::InvalidDimensions)?;
        let height = geometry
            .height
            .try_into()
            .map_err(|_| CodecError::InvalidDimensions)?;
        let mut encoder = Encoder::new(output, width, height, &[]).map_err(encoder_error)?;
        // NETSCAPE2.0 counts repetitions after the first play.
        if loops != 1 {
            encoder
                .set_repeat(if loops == 0 {
                    Repeat::Infinite
                } else {
                    Repeat::Finite(loops - 1)
                })
                .map_err(encoder_error)?;
        }
        Ok(Self {
            palette: super::palette::Palette::default(),
            encoder,
            quantizer: GifQuantizer::for_fps(100).map_err(encoder_error)?,
            quality,
        })
    }

    pub fn write(
        &mut self,
        rect: DiffRect,
        pixels: &[u8],
        ms: u64,
        clear: bool,
    ) -> Result<(), CodecError> {
        let mut frame = self.palette.frame(rect, pixels, self.quality);
        let mut ticks = self.quantizer.push_delay_ms(ms);
        while ticks > 0 {
            // A 1-centisecond tail would play at 100 ms in common browsers.
            let mut part = ticks.min(u16::MAX.into());
            if ticks - part == 1 {
                part -= 1;
            }
            ticks -= part;
            frame.delay = part as u16;
            frame.dispose = if clear && ticks == 0 {
                DisposalMethod::Background
            } else {
                DisposalMethod::Keep
            };
            self.encoder.write_frame(&frame).map_err(encoder_error)?;
        }
        Ok(())
    }

    pub fn finish(self) -> Result<W, CodecError> {
        self.encoder.into_inner().map_err(encoder_error)
    }
}
