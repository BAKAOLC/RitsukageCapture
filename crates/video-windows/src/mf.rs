use super::{
    validate_format, Apartment, PlatformVideoError as Error, VideoCapabilities, VideoProfile,
};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_locale::tr;
use ritsukage_video_core::{VideoCodec, VideoContainer, VideoError, VideoSink};
use std::{
    mem::MaybeUninit,
    path::{Path, PathBuf},
    ptr,
    sync::OnceLock,
};
use windows::{
    core::{Interface, Result as WinResult, GUID, HSTRING, PCWSTR},
    Win32::{
        Media::MediaFoundation::*,
        System::Com::{CoTaskMemFree, StructuredStorage::CreateStreamOnHGlobal},
    },
};

struct Runtime {
    _apartment: Apartment,
}
impl Runtime {
    fn start() -> WinResult<Self> {
        let com = Apartment::new()?;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        Ok(Self { _apartment: com })
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

fn available(category: GUID, major: GUID, subtype: GUID, flags: MFT_ENUM_FLAG) -> bool {
    let ty = MFT_REGISTER_TYPE_INFO {
        guidMajorType: major,
        guidSubtype: subtype,
    };
    let mut count = 0;
    let mut list = ptr::null_mut();
    unsafe {
        if MFTEnumEx(category, flags, None, Some(&ty), &mut list, &mut count).is_err() {
            return false;
        }
        if !list.is_null() {
            ptr::drop_in_place(ptr::slice_from_raw_parts_mut(list, count as usize));
            CoTaskMemFree(Some(list.cast()));
        }
    }
    count > 0
}

fn h264(flags: MFT_ENUM_FLAG) -> bool {
    available(
        MFT_CATEGORY_VIDEO_ENCODER,
        MFMediaType_Video,
        MFVideoFormat_H264,
        flags,
    )
}

fn aac() -> bool {
    available(
        MFT_CATEGORY_AUDIO_ENCODER,
        MFMediaType_Audio,
        MFAudioFormat_AAC,
        MFT_ENUM_FLAG_ALL,
    )
}

pub(super) fn profile_available(p: &VideoProfile) -> bool {
    let Ok(_runtime) = Runtime::start() else {
        return false;
    };
    let video = if p.codec == VideoCodec::Hevc {
        probe_main10(*p).is_ok()
    } else {
        h264(MFT_ENUM_FLAG_ALL)
    };
    video && (p.audio.is_none() || aac())
}

pub fn video_capabilities() -> VideoCapabilities {
    let runtime = Runtime::start();
    VideoCapabilities {
        h264: runtime.is_ok() && h264(MFT_ENUM_FLAG_ALL),
        hardware_encoder: runtime.is_ok() && h264(MFT_ENUM_FLAG_HARDWARE),
        aac: runtime.is_ok() && aac(),
        hdr: runtime.is_ok() && hdr_available(),
    }
}

/// A registered HEVC encoder may accept only 8-bit NV12. Negotiate Main10 with
/// a P010-only sink in memory. Do not touch the filesystem or any capture device.
pub fn hdr_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(_runtime) = Runtime::start() else {
            return false;
        };
        probe_main10(VideoProfile {
            container: VideoContainer::Mp4,
            codec: VideoCodec::Hevc,
            width: 1280,
            height: 720,
            fps: 30,
            audio: None,
        })
        .is_ok()
    })
}

fn writer_attributes(hdr: bool) -> WinResult<IMFAttributes> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, if hdr { 2 } else { 1 })?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        if hdr {
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        }
        Ok(attrs)
    }
}

fn probe_main10(p: VideoProfile) -> WinResult<()> {
    unsafe {
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let bytes = MFCreateMFByteStreamOnStream(&stream)?;
        let writer = MFCreateSinkWriterFromURL(PCWSTR::null(), &bytes, &writer_attributes(true)?)?;
        let video = writer.AddStream(&video_type(p, Some(75))?)?;
        configure_video(&writer, video, p)
    }
}

fn configure_video(writer: &IMFSinkWriter, video: u32, p: VideoProfile) -> WinResult<()> {
    unsafe {
        writer.SetInputMediaType(video, &video_type(p, None)?, None)?;
        if p.codec == VideoCodec::Hevc {
            // Disabling converters is incompatible with hardware transforms.
            // Reject an implicit conversion to NV12 before it loses precision.
            let ex = writer.cast::<IMFSinkWriterEx>()?;
            let mut category = GUID::zeroed();
            let mut transform = None;
            ex.GetTransformForStream(video, 0, Some(&mut category), &mut transform)?;
            let encoder = transform.ok_or(MF_E_TOPO_CODEC_NOT_FOUND)?;
            if category != MFT_CATEGORY_VIDEO_ENCODER
                || encoder.GetInputCurrentType(0)?.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_P010
                || encoder
                    .GetOutputCurrentType(0)?
                    .GetUINT32(&MF_MT_MPEG2_PROFILE)?
                    != eAVEncH265VProfile_Main_420_10.0 as u32
            {
                return Err(MF_E_INVALIDMEDIATYPE.into());
            }
        }
        Ok(())
    }
}

fn encoder_error(codec: VideoCodec, error: windows::core::Error) -> Error {
    if codec == VideoCodec::Hevc {
        Error::Unavailable(tr!(windows_hdr_encoding_unsupported_at_settings, error))
    } else {
        Error::Windows(error)
    }
}

fn video_type(p: VideoProfile, output_quality: Option<u8>) -> WinResult<IMFMediaType> {
    let hdr = p.codec == VideoCodec::Hevc;
    unsafe {
        let ty = MFCreateMediaType()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        ty.SetGUID(
            &MF_MT_SUBTYPE,
            match (hdr, output_quality.is_some()) {
                (true, true) => &MFVideoFormat_HEVC,
                (true, false) => &MFVideoFormat_P010,
                (false, true) => &MFVideoFormat_H264,
                (false, false) => &MFVideoFormat_NV12,
            },
        )?;
        ty.SetUINT64(
            &MF_MT_FRAME_SIZE,
            ((p.width as u64) << 32) | p.height as u64,
        )?;
        ty.SetUINT64(&MF_MT_FRAME_RATE, ((p.fps as u64) << 32) | 1)?;
        ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
        ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let (matrix, primaries, transfer) = if hdr {
            (
                MFVideoTransferMatrix_BT2020_10,
                MFVideoPrimaries_BT2020,
                MFVideoTransFunc_2084,
            )
        } else {
            (
                MFVideoTransferMatrix_BT709,
                MFVideoPrimaries_BT709,
                MFVideoTransFunc_709,
            )
        };
        ty.SetUINT32(&MF_MT_YUV_MATRIX, matrix.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_PRIMARIES, primaries.0 as u32)?;
        ty.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        if let Some(quality) = output_quality {
            ty.SetUINT32(&MF_MT_AVG_BITRATE, p.h264_bitrate(quality))?;
            if hdr {
                ty.SetUINT32(
                    &MF_MT_MPEG2_PROFILE,
                    eAVEncH265VProfile_Main_420_10.0 as u32,
                )?;
            }
        } else {
            let stride = if hdr { 2 * p.width } else { p.width };
            ty.SetUINT32(&MF_MT_DEFAULT_STRIDE, stride)?;
            ty.SetUINT32(&MF_MT_FIXED_SIZE_SAMPLES, 1)?;
            ty.SetUINT32(&MF_MT_SAMPLE_SIZE, stride * p.height / 2 * 3)?;
        }
        Ok(ty)
    }
}

fn audio_type(output: bool) -> WinResult<IMFMediaType> {
    unsafe {
        let ty = MFCreateMediaType()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        ty.SetGUID(
            &MF_MT_SUBTYPE,
            if output {
                &MFAudioFormat_AAC
            } else {
                &MFAudioFormat_PCM
            },
        )?;
        ty.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        ty.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
        ty.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        ty.SetUINT32(
            &MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
            if output { 20_000 } else { 192_000 },
        )?;
        if output {
            ty.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            ty.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
        } else {
            ty.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
        }
        Ok(ty)
    }
}

fn sample(
    size: usize,
    start: i64,
    end: i64,
    fill: impl FnOnce(&mut [MaybeUninit<u8>]),
) -> WinResult<IMFSample> {
    unsafe {
        let buffer = MFCreateAlignedMemoryBuffer(size as u32, MF_64_BYTE_ALIGNMENT)?;
        let mut dst = ptr::null_mut();
        buffer.Lock(&mut dst, None, None)?;
        // The new buffer is uninitialized and exclusively held until WriteSample.
        // Each producer fills it directly, without retaining scratch frames.
        fill(std::slice::from_raw_parts_mut(dst.cast(), size));
        buffer.Unlock()?;
        buffer.SetCurrentLength(size as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buffer)?;
        s.SetSampleTime(start)?;
        s.SetSampleDuration(end - start)?;
        Ok(s)
    }
}

// Drop order matters. Release the writer before removing the file or shutting down MF.
pub struct Mp4Writer {
    writer: IMFSinkWriter,
    temporary: tempfile::TempPath,
    destination: PathBuf,
    _runtime: Runtime,
    profile: VideoProfile,
    video: u32,
    audio: Vec<AudioStream>,
    video_end: i64,
}

struct AudioStream {
    id: u32,
    frames: u64,
}

impl Mp4Writer {
    pub fn create(path: &Path, p: VideoProfile) -> Result<Self, Error> {
        Self::create_tracks(path, p, usize::from(p.audio.is_some()))
    }

    pub fn create_tracks(path: &Path, p: VideoProfile, track_count: usize) -> Result<Self, Error> {
        Self::create_tracks_with_quality(path, p, track_count, 75)
    }

    pub fn create_tracks_with_quality(
        path: &Path,
        p: VideoProfile,
        track_count: usize,
        quality: u8,
    ) -> Result<Self, Error> {
        validate_format(&p)?;
        if track_count > 8 || (track_count != 0) != p.audio.is_some() {
            return Err(Error::InvalidSample);
        }
        if path.try_exists()? {
            return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
        }
        let runtime = Runtime::start()?;
        let destination = std::path::absolute(path)?;
        let temporary = tempfile::Builder::new()
            .prefix(".record-")
            .suffix(".mp4")
            .tempfile_in(destination.parent().ok_or(Error::InvalidSample)?)?
            .into_temp_path();
        unsafe {
            let attrs = writer_attributes(p.codec == VideoCodec::Hevc)?;
            let writer =
                MFCreateSinkWriterFromURL(&HSTRING::from(temporary.as_os_str()), None, &attrs)?;
            let video = writer
                .AddStream(&video_type(p, Some(quality))?)
                .map_err(|error| encoder_error(p.codec, error))?;
            let mut audio = Vec::with_capacity(track_count);
            for _ in 0..track_count {
                audio.push(AudioStream {
                    id: writer.AddStream(&audio_type(true)?)?,
                    frames: 0,
                });
            }
            configure_video(&writer, video, p).map_err(|error| encoder_error(p.codec, error))?;
            for track in &audio {
                writer.SetInputMediaType(track.id, &audio_type(false)?, None)?;
            }
            writer.BeginWriting()?;
            Ok(Self {
                writer,
                temporary,
                destination,
                _runtime: runtime,
                profile: p,
                video,
                audio,
                video_end: 0,
            })
        }
    }

    pub fn write_frame(
        &mut self,
        start_ns: u64,
        end_ns: u64,
        g: FrameGeometry,
        pixels: &[u8],
    ) -> Result<(), Error> {
        if self.profile.codec != VideoCodec::H264
            || g.width != self.profile.width
            || g.height != self.profile.height
            || g.byte_len().ok() != Some(pixels.len())
        {
            return Err(Error::InvalidSample);
        }
        self.write_video(start_ns, end_ns, pixels.len() / 4 * 3 / 2, |dest| {
            super::nv12::convert(g, pixels, dest);
        })
    }

    /// Limited-range BT.2020 non-constant luminance, PQ transfer. Each 10-bit
    /// value occupies bits 15..6, with a full Y plane followed by interleaved UV.
    pub fn write_p010(&mut self, start_ns: u64, end_ns: u64, pixels: &[u16]) -> Result<(), Error> {
        let size = std::mem::size_of_val(pixels);
        if self.profile.codec != VideoCodec::Hevc
            || size != (self.profile.width * self.profile.height * 3) as usize
        {
            return Err(Error::InvalidSample);
        }
        self.write_video(start_ns, end_ns, size, |dest| unsafe {
            // Supported Windows architectures are little endian. The fresh MF
            // sample owns exactly 'size' bytes, disjoint from the caller's frame.
            ptr::copy_nonoverlapping(pixels.as_ptr().cast(), dest.as_mut_ptr(), size);
        })
    }

    fn write_video(
        &mut self,
        start_ns: u64,
        end_ns: u64,
        size: usize,
        fill: impl FnOnce(&mut [MaybeUninit<u8>]),
    ) -> Result<(), Error> {
        let start = (start_ns / 100) as i64;
        let end = (end_ns / 100) as i64;
        if end <= start || start < self.video_end {
            return Err(Error::InvalidSample);
        }
        let frame = sample(size, start, end, fill)?;
        unsafe {
            self.writer.WriteSample(self.video, &frame)?;
        }
        self.video_end = end;
        Ok(())
    }

    /// Interleaved 48 kHz stereo. Derive both timestamps from the absolute sample count.
    pub fn write_audio(&mut self, pcm: &[f32]) -> Result<(), Error> {
        self.write_audio_track(0, pcm)
    }

    pub fn write_audio_track(&mut self, index: usize, pcm: &[f32]) -> Result<(), Error> {
        let stream = self.audio.get_mut(index).ok_or(Error::InvalidSample)?;
        if !pcm.len().is_multiple_of(2) || pcm.is_empty() || pcm.len() > u32::MAX as usize / 2 {
            return Err(Error::InvalidSample);
        }
        let next = stream.frames + pcm.len() as u64 / 2;
        let ticks = |n: u64| (n as u128 * 10_000_000 / 48_000) as i64;
        let block = sample(pcm.len() * 2, ticks(stream.frames), ticks(next), |dest| {
            for (dst, src) in dest.chunks_exact_mut(2).zip(pcm) {
                let [lo, hi] = ((src * 32768.).round() as i16).to_le_bytes();
                dst[0].write(lo);
                dst[1].write(hi);
            }
        })?;
        unsafe {
            self.writer.WriteSample(stream.id, &block)?;
        }
        stream.frames = next;
        Ok(())
    }
    pub fn finish(self) -> Result<(), Error> {
        if self.video_end == 0 || self.audio.iter().any(|track| track.frames == 0) {
            return Err(Error::InvalidSample);
        }
        unsafe {
            self.writer.Finalize()?;
        }
        drop(self.writer);
        self.temporary
            .persist_noclobber(self.destination)
            .map_err(|e| e.error)?;
        Ok(())
    }
    pub fn cancel(self) {
        drop(self)
    }
}

fn video_error(err: Error) -> VideoError {
    VideoError::EncoderUnavailable(err.to_string())
}
impl VideoSink for Mp4Writer {
    fn write_video_frame(
        &mut self,
        t: u64,
        g: FrameGeometry,
        pixels: &[u8],
    ) -> Result<(), VideoError> {
        self.write_frame(t, t + 1_000_000_000 / self.profile.fps as u64, g, pixels)
            .map_err(video_error)
    }
    fn finish(self: Box<Self>) -> Result<(), VideoError> {
        (*self).finish().map_err(video_error)
    }
}
