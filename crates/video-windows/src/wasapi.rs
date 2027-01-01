use super::{Apartment, AudioCapabilities};
use ritsukage_audio_core::{AudioError, AudioSource, AudioSourceStream};
use ritsukage_locale::tr;
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        mpsc::{self, Receiver, Sender},
        Arc,
    },
    thread::{self, JoinHandle},
};
use windows::{
    core::{Interface, Result as WinResult, HSTRING, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0},
        Media::Audio::*,
        System::{
            Com::{StructuredStorage::PropVariantToStringAlloc, *},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{CreateEventW, SetEvent, WaitForMultipleObjects},
        },
    },
};

fn flow(source: AudioSource) -> EDataFlow {
    match source {
        AudioSource::System => eRender,
        AudioSource::Microphone => eCapture,
    }
}

fn device(source: AudioSource, id: Option<&str>) -> WinResult<IMMDevice> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let Some(id) = id else {
            return devices.GetDefaultAudioEndpoint(flow(source), eConsole);
        };
        let endpoint = devices.GetDevice(&HSTRING::from(id))?;
        if endpoint.cast::<IMMEndpoint>()?.GetDataFlow()? != flow(source) {
            return Err(windows::core::Error::new(
                windows::Win32::Foundation::E_INVALIDARG,
                tr!(audio_device_unsupported_source),
            ));
        }
        Ok(endpoint)
    }
}

unsafe fn take_com_string(value: PWSTR) -> String {
    let text = String::from_utf16_lossy(value.as_wide());
    CoTaskMemFree(Some(value.as_ptr().cast()));
    text
}

pub fn audio_devices(source: AudioSource) -> Result<Vec<(String, String)>, AudioError> {
    enumerate_devices(source).map_err(unavailable)
}

fn enumerate_devices(source: AudioSource) -> WinResult<Vec<(String, String)>> {
    let _com = Apartment::new()?;
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let collection = devices.EnumAudioEndpoints(flow(source), DEVICE_STATE_ACTIVE)?;
        let mut result = Vec::new();
        for index in 0..collection.GetCount()? {
            let endpoint = collection.Item(index)?;
            let id = take_com_string(endpoint.GetId()?);
            let name = endpoint
                .OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                .and_then(|value| PropVariantToStringAlloc(&value))
                .map(|value| take_com_string(value))
                .unwrap_or_else(|_| id.clone());
            result.push((id, name));
        }
        Ok(result)
    }
}

pub fn audio_capabilities() -> AudioCapabilities {
    let com = Apartment::new();
    let system = com.is_ok() && device(AudioSource::System, None).is_ok();
    let microphone = com.is_ok() && device(AudioSource::Microphone, None).is_ok();
    AudioCapabilities {
        system,
        microphone,
        multiple_tracks: system && microphone,
    }
}

fn frame_at_qpc() -> WinResult<u64> {
    let (mut count, mut freq) = (0, 0);
    unsafe {
        QueryPerformanceCounter(&mut count)?;
        QueryPerformanceFrequency(&mut freq)?;
    }
    Ok((count as u128 * 48_000 / freq as u128) as u64)
}

struct Packet {
    start: u64,
    samples: Vec<f32>,
}

fn event() -> WinResult<OwnedHandle> {
    unsafe {
        let handle = CreateEventW(None, false, false, None)?;
        Ok(OwnedHandle::from_raw_handle(handle.0))
    }
}

fn capture(
    source: AudioSource,
    device_id: Option<&str>,
    ready: Sender<WinResult<u64>>,
    stop: Arc<OwnedHandle>,
    packets: mpsc::SyncSender<Packet>,
    recycled: Receiver<Vec<f32>>,
) -> WinResult<()> {
    let _com = Apartment::new()?;
    let signal = event()?;
    unsafe {
        let client: IAudioClient = device(source, device_id)?.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48000,
            nAvgBytesPerSec: 384000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        if source == AudioSource::System {
            flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
        }
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let handles = [HANDLE(stop.as_raw_handle()), HANDLE(signal.as_raw_handle())];
        client.SetEventHandle(handles[1])?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        if ready.send(Ok(frame_at_qpc()?)).is_err() {
            return client.Stop();
        }
        let mut spare = None;
        let mut last_end = 0u64;
        loop {
            // A timeout also polls older Windows loopback implementations
            // that don't signal when the playback endpoint is silent.
            match WaitForMultipleObjects(&handles, false, 20) {
                WAIT_OBJECT_0 => break,
                WAIT_FAILED => return Err(windows::core::Error::from_thread()),
                _ => {}
            }
            while capture.GetNextPacketSize()? > 0 {
                let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                let mut qpc = 0;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))?;
                let count = frames as usize * 2;
                let mut samples = spare
                    .take()
                    .or_else(|| recycled.try_recv().ok())
                    .unwrap_or_default();
                samples.clear();
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    samples.resize(count, 0.);
                } else {
                    samples
                        .extend_from_slice(std::slice::from_raw_parts(data.cast::<f32>(), count));
                }
                capture.ReleaseBuffer(frames)?;
                // WASAPI supplies the first sample's QPC timestamp in 100 ns units.
                let mut start =
                    if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 || qpc == 0 {
                        frame_at_qpc()?.saturating_sub(frames as u64)
                    } else {
                        ((qpc as u128 * 48_000 + 5_000_000) / 10_000_000) as u64
                    };
                // Small QPC jitter should not insert silent samples between
                // adjacent packets. Preserve genuine endpoint discontinuities.
                if flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 == 0
                    && start.abs_diff(last_end) <= 2
                {
                    start = last_end;
                }
                last_end = start + u64::from(frames);
                match packets.try_send(Packet { start, samples }) {
                    Err(mpsc::TrySendError::Disconnected(_)) => return client.Stop(),
                    Err(mpsc::TrySendError::Full(p)) => spare = Some(p.samples),
                    Ok(()) => {}
                }
            }
        }
        client.Stop()
    }
}

pub struct WasapiStream {
    stop: Arc<OwnedHandle>,
    worker: Option<JoinHandle<WinResult<()>>>,
    packets: Receiver<Packet>,
    recycle: mpsc::SyncSender<Vec<f32>>,
    pending: Option<Packet>,
    origin: u64,
    last_ns: u64,
}

fn unavailable(e: windows::core::Error) -> AudioError {
    AudioError::DeviceUnavailable(e.to_string())
}
impl WasapiStream {
    pub fn open(source: AudioSource) -> Result<Self, AudioError> {
        Self::open_device(source, None)
    }
    pub fn open_device(source: AudioSource, id: Option<&str>) -> Result<Self, AudioError> {
        let (tx, packets) = mpsc::sync_channel(200);
        let (recycle, recycled) = mpsc::sync_channel(16);
        let stop = Arc::new(event().map_err(unavailable)?);
        let stop_signal = Arc::clone(&stop);
        let (ready, started) = mpsc::channel();
        let device_id = id.map(str::to_owned);
        let worker = thread::spawn(move || {
            let result = capture(
                source,
                device_id.as_deref(),
                ready.clone(),
                stop_signal,
                tx,
                recycled,
            );
            if let Err(e) = &result {
                let _ = ready.send(Err(e.clone()));
            }
            result
        });
        let origin = started
            .recv()
            .map_err(|_| AudioError::DeviceUnavailable(tr!(capture_thread_unexpected_exit).into()))?
            .map_err(unavailable)?;
        Ok(Self {
            stop,
            worker: Some(worker),
            packets,
            recycle,
            pending: None,
            origin,
            last_ns: 0,
        })
    }
    pub fn reset_clock(&mut self) -> Result<(), AudioError> {
        self.origin = frame_at_qpc().map_err(unavailable)?;
        self.last_ns = 0;
        self.pending = None;
        while self.packets.try_recv().is_ok() {}
        Ok(())
    }
}

impl AudioSourceStream for WasapiStream {
    fn read_samples(&mut self, timestamp_ns: u64, output: &mut [f32]) -> Result<usize, AudioError> {
        if timestamp_ns < self.last_ns {
            return Err(AudioError::TimestampRegression);
        }
        if !output.len().is_multiple_of(2) {
            return Err(AudioError::InvalidFormat);
        }
        self.last_ns = timestamp_ns;
        let start =
            self.origin + ((timestamp_ns as u128 * 48_000 + 500_000_000) / 1_000_000_000) as u64;
        let end = start + output.len() as u64 / 2;
        output.fill(0.);
        loop {
            let packet = match self
                .pending
                .take()
                .map(Ok)
                .unwrap_or_else(|| self.packets.try_recv())
            {
                Ok(p) => p,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some(worker) = self.worker.take() {
                        if let Ok(Err(e)) = worker.join() {
                            return Err(unavailable(e));
                        }
                    }
                    return Err(AudioError::DeviceUnavailable(
                        tr!(the_device_has_stopped).into(),
                    ));
                }
            };
            let packet_end = packet.start + packet.samples.len() as u64 / 2;
            let first = start.max(packet.start);
            let last = end.min(packet_end);
            if first < last {
                let offset = (first - start) as usize * 2;
                let src = (first - packet.start) as usize * 2;
                let n = (last - first) as usize * 2;
                output[offset..offset + n].copy_from_slice(&packet.samples[src..src + n]);
            }
            if packet_end > end {
                self.pending = Some(packet);
                break;
            }
            let _ = self.recycle.try_send(packet.samples);
            if packet_end == end {
                break;
            }
        }
        Ok(output.len())
    }
    fn close(&mut self) {
        if let Some(worker) = self.worker.take() {
            unsafe {
                let _ = SetEvent(HANDLE(self.stop.as_raw_handle()));
            }
            let _ = worker.join();
        }
    }
}
impl Drop for WasapiStream {
    fn drop(&mut self) {
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamped_audio_preserves_gaps_and_packet_tails_across_reads() {
        let (tx, packets) = mpsc::sync_channel(2);
        let (recycle, returned) = mpsc::sync_channel(2);
        let mut stream = WasapiStream {
            stop: Arc::new(event().unwrap()),
            worker: None,
            packets,
            recycle,
            pending: None,
            origin: 100,
            last_ns: 0,
        };
        tx.send(Packet {
            start: 99,
            samples: vec![-1., -1., 1., 1.],
        })
        .unwrap();
        tx.send(Packet {
            start: 103,
            samples: vec![2., 2., 3., 3.],
        })
        .unwrap();
        let mut frame = [0.; 8];
        stream.read_samples(0, &mut frame).unwrap();
        assert_eq!(frame, [1., 1., 0., 0., 0., 0., 2., 2.]);
        stream
            .read_samples(4_000_000_000 / 48000, &mut frame)
            .unwrap();
        assert_eq!(frame, [3., 3., 0., 0., 0., 0., 0., 0.]);
        assert_eq!(returned.try_iter().count(), 2);
        assert!(matches!(
            stream.read_samples(0, &mut frame),
            Err(AudioError::TimestampRegression)
        ));
    }
}
