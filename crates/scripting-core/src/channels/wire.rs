use super::{clock, hub, MAX_BYTES, MIB};
use image::RgbaImage;
use ritsukage_locale::tr;
use std::{
    io::{self, ErrorKind, Read, Write},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

mod json;

static INCOMING: AtomicUsize = AtomicUsize::new(0);
pub(super) struct Reservation(usize);
impl Reservation {
    pub(super) fn acquire(bytes: usize) -> io::Result<Self> {
        INCOMING
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |total| {
                (total + bytes <= 128 * MIB).then_some(total + bytes)
            })
            .map_err(|_| io::Error::other(tr!(input_channel_buffers_full)))?;
        Ok(Self(bytes))
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        INCOMING.fetch_sub(self.0, Ordering::Relaxed);
    }
}

pub(super) trait Connection: Send {
    fn greet(&mut self, greeting: &[u8]) -> io::Result<()>;
    fn receive(&mut self, data: &mut [u8], deadline: Instant) -> io::Result<usize>;
}

impl<S: Read + Write + Send> Connection for S {
    fn greet(&mut self, greeting: &[u8]) -> io::Result<()> {
        self.write_all(greeting)
    }
    fn receive(&mut self, data: &mut [u8], _: Instant) -> io::Result<usize> {
        self.read(data)
    }
}

pub(super) struct Receiver {
    pub name: String,
    pub stop: Arc<AtomicBool>,
    pub timeout: Duration,
    pub decoder: Option<super::mpegts::Decoder>,
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, tr!(input_channel_invalid_packet))
}

struct Header {
    size: usize,
    width: u32,
    height: u32,
    timestamp: f64,
}

impl Header {
    fn parse(bytes: &[u8; 32], now: f64) -> io::Result<Self> {
        let size = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
        let width = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
        let height = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
        let timestamp = f64::from_le_bytes(bytes[24..].try_into().unwrap());
        let valid_layout = match bytes[5] {
            1 => {
                (1..=16384).contains(&width)
                    && (1..=16384).contains(&height)
                    && width as usize * height as usize * 4 == size
            }
            2 => width == 0 && height == 0 && size <= MIB,
            _ => false,
        };
        if &bytes[..4] != b"RGIP"
            || bytes[4] != 1
            || bytes[6..8] != [0; 2]
            || bytes[20..24] != [0; 4]
            || !(1..=MAX_BYTES).contains(&size)
            || !valid_layout
            || !(0.0..=now + 5.0).contains(&timestamp)
        {
            return Err(invalid());
        }
        Ok(Self {
            size,
            width,
            height,
            timestamp,
        })
    }
}

impl Receiver {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn read_exact(&self, source: &mut impl Connection, bytes: &mut [u8]) -> io::Result<bool> {
        let deadline = Instant::now() + self.timeout;
        let mut offset = 0;
        while offset < bytes.len() {
            if self.stopped() {
                return Ok(false);
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    tr!(input_channel_read_timeout),
                ));
            }
            match source.receive(&mut bytes[offset..], deadline) {
                Ok(0) if offset == 0 => return Ok(false),
                Ok(0) => return Err(invalid()),
                Ok(n) => offset += n,
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }

    pub fn serve(&self, source: &mut impl Connection) -> io::Result<()> {
        hub::connected(&self.name);
        if let Some(decoder) = &self.decoder {
            return decoder.serve(self, source);
        }
        let mut greeting = [0u8; 16];
        greeting[..4].copy_from_slice(b"RGIH");
        greeting[4..8].copy_from_slice(&1u32.to_le_bytes());
        greeting[8..].copy_from_slice(&clock().to_le_bytes());
        source.greet(&greeting)?;
        let mut header = [0u8; 32];
        while self.read_exact(source, &mut header)? {
            let packet = Header::parse(&header, clock())?;
            let _memory = Reservation::acquire(packet.size)?;
            let mut payload = vec![0; packet.size];
            if !self.read_exact(source, &mut payload)? {
                return Err(invalid());
            }
            let timestamp = if packet.timestamp == 0.0 {
                clock()
            } else {
                packet.timestamp
            };
            if packet.width == 0 {
                let (value, bytes) = json::parse(&payload)?;
                hub::publish_data(&self.name, timestamp, value, bytes);
            } else {
                // Reuse the receive allocation as the immutable layout snapshot.
                for pixel in payload.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                let image = RgbaImage::from_raw(packet.width, packet.height, payload)
                    .ok_or_else(invalid)?;
                hub::publish_frame(&self.name, timestamp, image);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::{frame_at, script};
    use serde_json::json;
    use std::io::Cursor;

    #[derive(Default)]
    struct Memory {
        incoming: Cursor<Vec<u8>>,
        greeting: Vec<u8>,
    }

    impl Connection for Memory {
        fn greet(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.greeting.extend_from_slice(bytes);
            Ok(())
        }
        fn receive(&mut self, data: &mut [u8], _: Instant) -> io::Result<usize> {
            let n = data.len().min(3);
            self.incoming.read(&mut data[..n])
        }
    }

    fn packet(kind: u8, payload: &[u8], timestamp: f64) -> Vec<u8> {
        let mut bytes = vec![0u8; 32];
        bytes[..4].copy_from_slice(b"RGIP");
        bytes[4] = 1;
        bytes[5] = kind;
        bytes[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        if kind == 1 {
            bytes[12] = 1;
            bytes[16] = 1;
        }
        bytes[24..].copy_from_slice(&timestamp.to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn fragmented_frames_and_json_keep_independent_clocks_and_reconnect_cleanly() {
        let name = "framed-memory";
        let receiver = Receiver {
            name: name.to_owned(),
            stop: Arc::new(AtomicBool::new(false)),
            timeout: Duration::from_secs(2),
            decoder: None,
        };
        let mut io = Memory::default();
        *io.incoming.get_mut() = [
            packet(1, &[3, 2, 1, 255], 1.0),
            packet(2, br#"{"x":14}"#, 1.0),
            packet(1, &[8, 7, 6, 255], 2.0),
            packet(2, br#"{"x":2}"#, 0.5),
            packet(1, &[9, 9, 9, 255], 1.5),
        ]
        .concat();
        receiver.serve(&mut io).unwrap();
        assert_eq!(&io.greeting[..8], b"RGIH\x01\0\0\0");
        let stamp = f64::from_le_bytes(io.greeting[8..].try_into().unwrap());
        assert!(stamp.is_finite() && stamp <= clock());
        let (_, picture) = frame_at(name, 1.5, 1.0, false).unwrap();
        assert_eq!(picture[(0, 0)].0, [1, 2, 3, 255]);
        assert!(frame_at(name, 3.1, 1.0, false).is_none());
        let reading = script("inputs.read", &[json!(name)]).unwrap();
        assert_eq!(reading["value"]["x"], 14);
        let args = [json!(name), reading["version"].clone(), json!(0)];
        assert!(script("inputs.wait", &args).unwrap().is_null());
        hub::disconnected(name, None);
        let closing = script("inputs.wait", &args).unwrap();
        assert_eq!(closing["value"]["x"], 14);
        assert_eq!(closing["connected"], false);
        assert!(frame_at(name, 2.0, 1.0, false).is_none());
        assert_eq!(frame_at(name, 4.0, 1.0, true).unwrap().0, 2.0);
        receiver.serve(&mut Memory::default()).unwrap();
        assert!(script("inputs.read", &[json!(name)]).unwrap()["value"].is_null());
        assert!(frame_at(name, 4.0, 1.0, true).is_none());
        hub::remove(name);
    }

    #[test]
    fn rejects_malformed_packets_before_publication() {
        let mut header: [u8; 32] = packet(1, &[1, 2, 3, 4], 10.0)[..32].try_into().unwrap();
        assert!(Header::parse(&header, 4.0).is_err());
        header[12] = 2;
        assert!(Header::parse(&header, 10.0).is_err());
        assert!(super::json::parse(br#"{"x":1,"x":2}"#).is_err());
    }
}
