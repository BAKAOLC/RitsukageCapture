use super::Info;
use anyhow::{ensure, Context, Result};
use ritsukage_locale::tr;
use std::{mem::ManuallyDrop, path::Path};
use windows::{
    core::{Interface, GUID, HSTRING},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::{Audio::*, MediaFoundation::*},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, StructuredStorage::*, CLSCTX_ALL,
                COINIT_MULTITHREADED,
            },
            Variant::VT_I8,
        },
    },
};
struct Runtime {
    initialized: bool,
}
impl Runtime {
    fn start() -> Result<Self> {
        unsafe {
            let status = CoInitializeEx(None, COINIT_MULTITHREADED);
            let initialized = status != RPC_E_CHANGED_MODE;
            if initialized {
                status.ok()?;
            }
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                if initialized {
                    CoUninitialize();
                }
                return Err(e.into());
            }
            Ok(Self { initialized })
        }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.initialized {
                CoUninitialize();
            }
        }
    }
}

fn display_aperture(source: &IMFMediaType) -> Option<MFVideoArea> {
    let mut bytes = [0u8; std::mem::size_of::<MFVideoArea>()];
    unsafe {
        source
            .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut bytes, None)
            .ok()?;
        Some(bytes.as_ptr().cast::<MFVideoArea>().read_unaligned())
    }
}

pub(super) fn video_dimensions(path: &Path) -> Option<(u32, u32)> {
    let _runtime = Runtime::start().ok()?;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).ok()?;
        let media = reader
            .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
            .ok()?;
        if let Some(rect) = display_aperture(&media) {
            return Some((rect.Area.cx.try_into().ok()?, rect.Area.cy.try_into().ok()?));
        }
        let size = media.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        Some(((size >> 32) as u32, size as u32))
    }
}

struct Stream {
    reader: IMFSourceReader,
    index: u32,
    size: Option<u64>,
    hdr: bool,
    _runtime: Runtime,
}
impl Stream {
    fn open(path: &Path, audio: Option<usize>, require_hdr: bool) -> Result<(Self, usize)> {
        let runtime = Runtime::start()?;
        unsafe {
            let mut settings = None;
            MFCreateAttributes(&mut settings, 1)?;
            let settings = settings.context(tr!(video_reader_settings_init_failed))?;
            if audio.is_none() && !require_hdr {
                settings.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            }
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &settings)?;
            let mut video = None;
            let mut tracks = vec![];
            for i in 0.. {
                let ty = match reader.GetNativeMediaType(i, 0) {
                    Ok(t) => t,
                    Err(e) if e.code() == MF_E_INVALIDSTREAMNUMBER => break,
                    Err(e) => return Err(e.into()),
                };
                let major = ty.GetGUID(&MF_MT_MAJOR_TYPE)?;
                if major == MFMediaType_Video && video.is_none() {
                    video = Some(i);
                }
                if major == MFMediaType_Audio {
                    tracks.push(i);
                }
            }
            let index = if let Some(n) = audio {
                *tracks.get(n).context(tr!(audio_track_not_found))?
            } else {
                video.context(tr!(video_track_missing))?
            };
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(index, true)?;
            let media = MFCreateMediaType()?;
            let mut hdr = false;
            if audio.is_some() {
                media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                media.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
                media.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, 48_000)?;
                media.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                media.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                media.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                media.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 192_000)?;
            } else {
                media.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                // H.264 can pad the decoded height to a multiple of 16.
                // Negotiate the visible frame rather than copying padded rows.
                let source = reader.GetNativeMediaType(index, 0)?;
                let pq = source.GetUINT32(&MF_MT_TRANSFER_FUNCTION).ok()
                    == Some(MFVideoTransFunc_2084.0 as u32);
                // Advanced processing can letterbox padded HEVC surfaces and
                // return a blank UV plane. Use the decoder's native P010 data.
                if pq && !require_hdr {
                    return Self::open(path, None, true);
                }
                ensure!(
                    !require_hdr || pq || source.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_HEVC,
                    tr!(hdr_recording_track_missing)
                );
                hdr = require_hdr || pq;
                if hdr {
                    media.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_P010)?;
                    media.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_2084.0 as u32)?;
                    media.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT2020.0 as u32)?;
                    media.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT2020_10.0 as u32)?;
                } else {
                    media.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                }
                media.SetUINT64(&MF_MT_FRAME_SIZE, source.GetUINT64(&MF_MT_FRAME_SIZE)?)?;
            }
            reader
                .SetCurrentMediaType(index, None, &media)
                .context(tr!(system_decoder_unsupported_track))?;
            let size = if audio.is_none() {
                if hdr {
                    ensure!(
                        reader.GetCurrentMediaType(index)?.GetGUID(&MF_MT_SUBTYPE)?
                            == MFVideoFormat_P010,
                        tr!(system_decoder_hdr_precision_loss)
                    );
                }
                Some(
                    reader
                        .GetCurrentMediaType(index)?
                        .GetUINT64(&MF_MT_FRAME_SIZE)?,
                )
            } else {
                None
            };
            Ok((
                Self {
                    reader,
                    index,
                    size,
                    hdr,
                    _runtime: runtime,
                },
                tracks.len(),
            ))
        }
    }
    fn seek(&self, ns: u64) -> Result<()> {
        let value = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_I8,
                    Anonymous: PROPVARIANT_0_0_0 {
                        hVal: (ns / 100) as i64,
                    },
                    ..Default::default()
                }),
            },
        };
        unsafe {
            self.reader.SetCurrentPosition(&GUID::zeroed(), &value)?;
        }
        Ok(())
    }
    fn read(&self) -> Result<Option<(i64, IMFSample)>> {
        loop {
            let (mut flags, mut t, mut sample) = (0, 0, None);
            unsafe {
                self.reader.ReadSample(
                    self.index,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut t),
                    Some(&mut sample),
                )?;
            }
            ensure!(
                flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
                tr!(media_file_read_failed)
            );
            // Decoders report a type change at the first SPS or after a seek,
            // even when the negotiated pixel and sample layouts are unchanged.
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                unsafe {
                    let ty = self.reader.GetCurrentMediaType(self.index)?;
                    if let Some(size) = self.size {
                        let changed = ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
                        ensure!(
                            ty.GetGUID(&MF_MT_SUBTYPE)?
                                == if self.hdr {
                                    MFVideoFormat_P010
                                } else {
                                    MFVideoFormat_RGB32
                                }
                                && changed == size,
                            tr!(playback_video_format_changed)
                        );
                    } else {
                        ensure!(
                            ty.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_PCM
                                && ty.GetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE)? == 16
                                && ty.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)? == 48000
                                && ty.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? == 2,
                            tr!(playback_audio_format_changed)
                        );
                    }
                }
            }
            if let Some(sample) = sample {
                return Ok(Some((t * 100, sample)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }
}

pub(crate) struct Video {
    stream: Stream,
    info: Info,
    stride: i32,
    offset: (usize, usize),
    pub p010: Option<Vec<u16>>,
}
impl Video {
    pub fn open(path: &Path, require_hdr: bool) -> Result<(Self, Info)> {
        let (stream, tracks) = Stream::open(path, None, require_hdr)?;
        unsafe {
            let mut val = stream
                .reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let duration = PropVariantToUInt64(&val);
            PropVariantClear(&mut val)?;
            let media = stream.reader.GetCurrentMediaType(stream.index)?;
            let size = media.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let coded_width = (size >> 32) as u32;
            let mut width = coded_width;
            let mut height = size as u32;
            let mut offset = (0, 0);
            if stream.hdr {
                let source = stream.reader.GetNativeMediaType(stream.index, 0)?;
                if let Some(rect) = display_aperture(&source) {
                    width = rect.Area.cx as u32;
                    height = rect.Area.cy as u32;
                    offset = (rect.OffsetX.value as usize, rect.OffsetY.value as usize);
                    ensure!(
                        width <= coded_width
                            && height <= size as u32
                            && offset.0 <= (coded_width - width) as usize
                            && offset.1 <= (size as u32 - height) as usize,
                        tr!(invalid_video_aperture)
                    );
                }
            }
            ensure!(
                !stream.hdr || (width % 2 == 0 && height % 2 == 0),
                tr!(hdr_dimensions_must_be_even)
            );
            let rate = media.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(30 << 32 | 1);
            let fps =
                (((rate >> 32) as f64 / (rate as u32).max(1) as f64).round() as u32).clamp(1, 100);
            let info = Info {
                width,
                height,
                fps,
                duration_ms: duration?.div_ceil(10_000),
                tracks,
            };
            let stride = media
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| s as i32)
                .unwrap_or(if stream.hdr {
                    coded_width as i32 * 2
                } else {
                    -(width as i32) * 4
                });
            Ok((
                Self {
                    p010: stream.hdr.then(Vec::new),
                    stream,
                    info,
                    stride,
                    offset,
                },
                info,
            ))
        }
    }
    pub fn seek(&mut self, ns: u64) -> Result<()> {
        self.stream.seek(ns)
    }
    pub fn next(&mut self, dest: &mut Vec<u8>) -> Result<Option<(u64, u64)>> {
        let Some((time, sample)) = self.stream.read()? else {
            return Ok(None);
        };
        let hdr = self.stream.hdr;
        let size = self.stream.size.unwrap();
        let row = (size >> 32) as usize * if hdr { 2 } else { 4 };
        let mut height = size as u32 as usize;
        let dest = if let Some(samples) = &mut self.p010 {
            dest.clear();
            height += height / 2;
            samples.resize(row * height / 2, 0);
            // P010 consists of a luma plane followed by half as many UV rows.
            // All Windows Media Foundation targets use little-endian words.
            unsafe {
                std::slice::from_raw_parts_mut(samples.as_mut_ptr().cast::<u8>(), row * height)
            }
        } else {
            dest.resize(row * height, 0);
            dest.as_mut_slice()
        };
        unsafe {
            let duration = sample.GetSampleDuration().unwrap_or(0).max(0) as u64 * 100;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            if let Ok(surface) = buffer.cast::<IMF2DBuffer>() {
                if hdr {
                    surface.ContiguousCopyTo(dest)?;
                } else {
                    let mut stride = 0;
                    surface.Lock2D(&mut ptr, &mut stride)?;
                    // Lock2D points at the top row and supplies a signed pitch.
                    for (i, target) in dest.chunks_exact_mut(row).enumerate() {
                        std::ptr::copy_nonoverlapping(
                            ptr.offset(i as isize * stride as isize),
                            target.as_mut_ptr(),
                            row,
                        );
                    }
                    surface.Unlock2D()?;
                }
            } else {
                let mut length = 0;
                buffer.Lock(&mut ptr, None, Some(&mut length))?;
                let stride = self.stride.unsigned_abs() as usize;
                if stride < row || (length as usize) < (height - 1) * stride + row {
                    buffer.Unlock()?;
                    anyhow::bail!(tr!(decoder_invalid_frame_size));
                }
                for (i, target) in dest.chunks_exact_mut(row).enumerate() {
                    let y = if self.stride < 0 { height - 1 - i } else { i };
                    std::ptr::copy_nonoverlapping(ptr.add(y * stride), target.as_mut_ptr(), row);
                }
                buffer.Unlock()?;
            }
            if let Some(raw) = &mut self.p010 {
                // HEVC pads each plane independently to coding block boundaries.
                let pitch = row / 2;
                let (w, h) = (self.info.width as usize, self.info.height as usize);
                let (x, y) = self.offset;
                if w != pitch || h != size as u32 as usize {
                    let uv = (size as u32 as usize + y / 2) * pitch + x;
                    for (start, target, lines) in [(y * pitch + x, 0, h), (uv, w * h, h / 2)] {
                        if start == target && w == pitch {
                            continue;
                        }
                        for j in 0..lines {
                            let i = start + j * pitch;
                            raw.copy_within(i..i + w, target + j * w);
                        }
                    }
                    raw.truncate(w * h * 3 / 2);
                }
            } else {
                for pixel in dest.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
            }
            Ok(Some((time.max(0) as u64, duration)))
        }
    }
}
pub(crate) struct Audio(Stream);
impl Audio {
    pub fn open(path: &Path, index: usize, ns: u64) -> Result<Self> {
        let (stream, _) = Stream::open(path, Some(index), false)?;
        if ns > 0 {
            stream.seek(ns)?;
        }
        Ok(Self(stream))
    }
    pub fn next(&mut self, pcm: &mut Vec<f32>) -> Result<Option<i64>> {
        let Some((time, sample)) = self.0.read()? else {
            return Ok(None);
        };
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr = std::ptr::null_mut();
            let mut length = 0;
            buffer.Lock(&mut ptr, None, Some(&mut length))?;
            pcm.clear();
            pcm.extend(
                std::slice::from_raw_parts(ptr, length as usize)
                    .chunks_exact(2)
                    .map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.),
            );
            buffer.Unlock()?;
        }
        Ok(Some(time))
    }
}

pub(crate) struct Speaker {
    render: IAudioRenderClient,
    client: IAudioClient,
    capacity: u32,
    _runtime: Runtime,
}

impl Speaker {
    pub fn open() -> Result<Self> {
        let runtime = Runtime::start()?;
        unsafe {
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let endpoint = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: 48000,
                nAvgBytesPerSec: 384000,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                600_000,
                0,
                &format,
                None,
            )?;
            let render = client.GetService()?;
            let capacity = client.GetBufferSize()?;
            client.Start()?;
            Ok(Self {
                render,
                client,
                capacity,
                _runtime: runtime,
            })
        }
    }

    pub fn ready(&self) -> Result<bool> {
        Ok(unsafe { self.client.GetCurrentPadding()? } + 480 <= self.capacity)
    }

    pub fn submit(&mut self, samples: &[f32]) -> Result<()> {
        let frames = (samples.len() / 2) as u32;
        unsafe {
            let target = self.render.GetBuffer(frames)?;
            std::ptr::copy_nonoverlapping(samples.as_ptr(), target.cast(), samples.len());
            self.render.ReleaseBuffer(frames, 0)?;
        }
        Ok(())
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
