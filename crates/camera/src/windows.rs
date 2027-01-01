use super::{CameraDevice, Latest};
use anyhow::{ensure, Context, Result};
use ritsukage_locale::tr;
use std::{
    ptr,
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
};
use windows::{
    core::{implement, Interface, Ref, Result as WinResult, GUID, HRESULT, HSTRING},
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        Media::MediaFoundation::*,
        System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED},
    },
};

struct Runtime {
    initialized: bool,
}

impl Runtime {
    fn start() -> WinResult<Self> {
        unsafe {
            let status = CoInitializeEx(None, COINIT_MULTITHREADED);
            let initialized = status != RPC_E_CHANGED_MODE;
            if initialized {
                status.ok()?;
            }
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_FULL) {
                if initialized {
                    CoUninitialize();
                }
                return Err(error);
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

fn attributes() -> Result<IMFAttributes> {
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, 2)? };
    attrs.context(tr!(media_attributes_creation_failed))
}

fn camera_attributes() -> Result<IMFAttributes> {
    let attrs = attributes()?;
    unsafe {
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
    }
    Ok(attrs)
}

fn property(device: &IMFActivate, key: &GUID) -> Result<String> {
    unsafe {
        let len = device.GetStringLength(key)? as usize;
        let mut value = vec![0; len + 1];
        device.GetString(key, &mut value, None)?;
        Ok(String::from_utf16(&value[..len])?)
    }
}

pub(super) fn list_devices() -> Result<Vec<CameraDevice>> {
    let _runtime = Runtime::start()?;
    let mut devices = ptr::null_mut();
    let mut count = 0;
    unsafe {
        MFEnumDeviceSources(&camera_attributes()?, &mut devices, &mut count)?;
        if devices.is_null() {
            return Ok(Vec::new());
        }
        let entries = std::slice::from_raw_parts_mut(devices, count as usize);
        let result = entries
            .iter()
            .flatten()
            .map(|device| {
                Ok(CameraDevice {
                    id: property(
                        device,
                        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                    )?,
                    name: property(device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)?,
                })
            })
            .collect();
        ptr::drop_in_place(entries);
        CoTaskMemFree(Some(devices.cast()));
        result
    }
}

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

// Some cameras default to a 4K stream even for a small picture-in-picture.
// Prefer a native preview mode to avoid converting and copying a full 4K frame.
fn preview_mode(reader: &IMFSourceReader) -> Option<IMFMediaType> {
    unsafe {
        let default = reader.GetCurrentMediaType(VIDEO).ok()?;
        let size = default.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        if size >> 32 <= 1280 && size as u32 <= 720 {
            return None;
        }
        (0..)
            .map_while(|index| reader.GetNativeMediaType(VIDEO, index).ok())
            .filter_map(|ty| {
                let size = ty.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
                let width = (size >> 32) as u32;
                let height = size as u32;
                if !(480..=1280).contains(&width) || !(360..=720).contains(&height) {
                    return None;
                }
                let rate = ty.GetUINT64(&MF_MT_FRAME_RATE).ok()?;
                let fps = ((rate >> 32) as u32).checked_div(rate as u32)?;
                Some(((fps < 24, height.abs_diff(480), fps.abs_diff(30)), ty))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, ty)| ty)
    }
}

#[derive(Default, Clone, Copy)]
struct Format {
    width: u32,
    height: u32,
    stride: i32,
}

impl Format {
    fn read(reader: &IMFSourceReader) -> Result<Self> {
        unsafe {
            let ty = reader.GetCurrentMediaType(VIDEO)?;
            ensure!(
                ty.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_RGB32,
                tr!(camera_rgb32_unavailable)
            );
            let size = ty.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let width = (size >> 32) as u32;
            let height = size as u32;
            let stride = match ty.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                Ok(value) => value as i32,
                Err(_) => MFGetStrideForBitmapInfoHeader(MFVideoFormat_RGB32.data1, width)?,
            };
            Ok(Self {
                width,
                height,
                stride,
            })
        }
    }

    fn publish(self, sample: &IMFSample, latest: &Latest) -> Result<()> {
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            if let Ok(surface) = buffer.cast::<IMF2DBuffer2>() {
                let mut first = ptr::null_mut();
                let mut base = ptr::null_mut();
                let mut pitch = 0;
                let mut len = 0;
                surface.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut first,
                    &mut pitch,
                    &mut base,
                    &mut len,
                )?;
                // Lock2D exposes the top scanline even for bottom-up surfaces.
                // Use the negotiated pitch, which can include alignment padding.
                let offset =
                    first.offset_from(base) + pitch.min(0) as isize * (self.height as isize - 1);
                let result = std::slice::from_raw_parts(base, len as usize)
                    .get(offset as usize..)
                    .with_context(|| tr!(camera_invalid_scanline))
                    .and_then(|pixels| latest.publish(pixels, self.width, self.height, pitch));
                surface.Unlock2D()?;
                return result;
            }
            let mut bytes = ptr::null_mut();
            let mut len = 0;
            buffer.Lock(&mut bytes, None, Some(&mut len))?;
            let pixels = std::slice::from_raw_parts(bytes, len as usize);
            let result = latest.publish(pixels, self.width, self.height, self.stride);
            buffer.Unlock()?;
            result
        }
    }
}

enum Signal {
    Read,
    FormatChanged,
    Stop,
}

#[implement(IMFSourceReaderCallback)]
struct Callback {
    latest: Arc<Latest>,
    format: Arc<Mutex<Format>>,
    sender: mpsc::Sender<Signal>,
}

impl Callback {
    fn accept(&self, status: HRESULT, flags: u32, sample: Ref<IMFSample>) -> Result<Signal> {
        status.ok()?;
        let ended = MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0;
        ensure!(flags & ended as u32 == 0, tr!(camera_disconnected));
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            return Ok(Signal::FormatChanged);
        }
        if let Some(sample) = sample.as_ref() {
            let format = *self.format.lock().unwrap();
            format.publish(sample, &self.latest)?;
        }
        Ok(Signal::Read)
    }
}

impl IMFSourceReaderCallback_Impl for Callback_Impl {
    fn OnReadSample(
        &self,
        status: HRESULT,
        _: u32,
        flags: u32,
        _: i64,
        sample: Ref<IMFSample>,
    ) -> WinResult<()> {
        let signal = self.accept(status, flags, sample).unwrap_or_else(|error| {
            self.latest.fail(error);
            Signal::Stop
        });
        let _ = self.sender.send(signal);
        Ok(())
    }

    fn OnFlush(&self, _: u32) -> WinResult<()> {
        Ok(())
    }

    fn OnEvent(&self, _: u32, _: Ref<IMFMediaEvent>) -> WinResult<()> {
        Ok(())
    }
}

struct Device(IMFMediaSource);

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.Shutdown();
        }
    }
}

// Issue one asynchronous request at a time. Shutdown can wake the reader even
// when the device stops delivering samples, without blocking the recording clock.
fn capture(
    id: &str,
    latest: Arc<Latest>,
    sender: mpsc::Sender<Signal>,
    receiver: mpsc::Receiver<Signal>,
) -> Result<()> {
    let _runtime = Runtime::start()?;
    let attrs = camera_attributes()?;
    let format = Arc::new(Mutex::new(Format::default()));
    let callback: IMFSourceReaderCallback = Callback {
        latest,
        format: format.clone(),
        sender,
    }
    .into();
    let settings = attributes()?;
    unsafe {
        attrs.SetString(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            &HSTRING::from(id),
        )?;
        let device = Device(MFCreateDeviceSource(&attrs)?);
        settings.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        settings.SetUINT32(&MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN, 1)?;
        settings.SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &callback)?;
        let reader = MFCreateSourceReaderFromMediaSource(&device.0, &settings)?;
        if let Some(mode) = preview_mode(&reader) {
            let _ = reader.SetCurrentMediaType(VIDEO, None, &mode);
        }
        let ty = MFCreateMediaType()?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        ty.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(VIDEO, None, &ty)?;
        *format.lock().unwrap() = Format::read(&reader)?;
        loop {
            reader.ReadSample(VIDEO, 0, None, None, None, None)?;
            match receiver.recv()? {
                Signal::Read => (),
                Signal::FormatChanged => *format.lock().unwrap() = Format::read(&reader)?,
                Signal::Stop => {
                    let _ = reader.Flush(VIDEO);
                    break;
                }
            }
        }
    }
    Ok(())
}

pub(super) struct Stream {
    sender: mpsc::Sender<Signal>,
    worker: Option<JoinHandle<()>>,
}

impl Stream {
    pub(super) fn open(id: &str, latest: Arc<Latest>) -> Result<Self> {
        let id = id.to_owned();
        let (sender, receiver) = mpsc::channel();
        let requests = sender.clone();
        let worker = thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                if let Err(error) = capture(&id, latest.clone(), requests, receiver) {
                    latest.fail(error);
                }
            })?;
        Ok(Self {
            sender,
            worker: Some(worker),
        })
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.sender.send(Signal::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_foundation_callback_reads_a_bottom_up_surface_without_a_device() -> Result<()> {
        let _runtime = Runtime::start()?;
        let latest = Arc::new(Latest::default());
        let (sender, receiver) = mpsc::channel();
        let callback: IMFSourceReaderCallback = Callback {
            latest: latest.clone(),
            format: Arc::new(Mutex::new(Format {
                width: 2,
                height: 2,
                stride: -8,
            })),
            sender,
        }
        .into();
        unsafe {
            let buffer = MFCreate2DMediaBuffer(2, 2, MFVideoFormat_RGB32.data1, true)?;
            let surface = buffer.cast::<IMF2DBuffer>()?;
            let mut first = ptr::null_mut();
            let mut pitch = 0;
            surface.Lock2D(&mut first, &mut pitch)?;
            ptr::write_bytes(first, 17, 8);
            ptr::write_bytes(first.offset(pitch as isize), 42, 8);
            surface.Unlock2D()?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            callback.OnReadSample(HRESULT(0), VIDEO, 0, 0, &sample)?;
        }
        assert!(matches!(receiver.try_recv()?, Signal::Read));
        let frame = latest.read(std::time::Instant::now())?.unwrap();
        assert_eq!(&frame.bgra[..8], &[17; 8]);
        assert_eq!(&frame.bgra[8..], &[42; 8]);
        Ok(())
    }
}
