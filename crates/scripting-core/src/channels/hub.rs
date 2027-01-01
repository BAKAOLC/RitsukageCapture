use super::{clock, Control, Listener, ScriptError, MAX_BYTES, MIB, POLL};
use image::RgbaImage;
use ritsukage_locale::tr;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Condvar, LazyLock, Mutex},
    time::{Duration, Instant},
};

const TOTAL_BYTES: usize = 256 * MIB;
const HISTORY: usize = 120;
static HUB: LazyLock<Mutex<Hub>> = LazyLock::new(|| Mutex::new(Hub::default()));
static CHANGED: Condvar = Condvar::new();

#[derive(Default)]
struct Hub {
    channels: BTreeMap<String, Channel>,
    version: i64,
}

#[derive(Default)]
struct Channel {
    connected: bool,
    packets: u64,
    timestamp: Option<f64>,
    error: Option<String>,
    frames: VecDeque<(f64, Arc<RgbaImage>)>,
    published: u64,
    dropped: u64,
    frame_time: Option<f64>,
    frame_version: i64,
    data: Option<Arc<Value>>,
    data_version: i64,
    data_time: f64,
    frame_bytes: usize,
    data_bytes: usize,
}

impl Channel {
    fn bytes(&self) -> usize {
        self.frame_bytes + self.data_bytes
    }

    fn evict(&mut self) {
        let (_, image) = self.frames.pop_front().unwrap();
        self.frame_bytes -= image.as_raw().len();
        self.dropped += 1;
    }

    fn accepted(&mut self, timestamp: f64) {
        self.timestamp = Some(timestamp);
        self.packets += 1;
    }
}

impl Hub {
    fn advance(&mut self) -> i64 {
        self.version += 1;
        self.version
    }

    fn make_room(&mut self, extra: usize) {
        let mut total = self.channels.values().map(Channel::bytes).sum::<usize>() + extra;
        while total > TOTAL_BYTES {
            // At most 16 small JSON snapshots can remain without a frame.
            let Some(oldest) = self
                .channels
                .values_mut()
                .filter(|c| !c.frames.is_empty())
                .min_by(|a, b| a.frames[0].0.total_cmp(&b.frames[0].0))
            else {
                break;
            };
            total -= oldest.frames[0].1.as_raw().len();
            oldest.evict();
        }
    }
}

pub(super) fn connected(name: &str) {
    let mut hub = HUB.lock().unwrap();
    let version = hub.advance();
    let channel = hub.channels.entry(name.to_owned()).or_default();
    *channel = Channel {
        connected: true,
        packets: channel.packets,
        timestamp: channel.timestamp,
        data_version: version,
        data_time: clock(),
        ..Channel::default()
    };
    CHANGED.notify_all();
}

pub(super) fn disconnected(name: &str, error: Option<String>) {
    let mut hub = HUB.lock().unwrap();
    let version = hub.advance();
    let channel = hub.channels.entry(name.to_owned()).or_default();
    if channel.connected {
        channel.connected = false;
        channel.data_version = version;
        CHANGED.notify_all();
    }
    channel.error = error;
}

pub(super) fn remove(name: &str) {
    HUB.lock().unwrap().channels.remove(name);
    CHANGED.notify_all();
}

pub(super) fn publish_frame(name: &str, timestamp: f64, image: RgbaImage) {
    let mut hub = HUB.lock().unwrap();
    let Some(channel) = hub.channels.get_mut(name) else {
        return;
    };
    let size = image.as_raw().len();
    if channel.frame_time.is_some_and(|prev| timestamp <= prev)
        || size + channel.data_bytes > MAX_BYTES
    {
        channel.dropped += 1;
        return;
    }
    while channel.frames.len() >= HISTORY || channel.bytes() + size > MAX_BYTES {
        channel.evict();
    }
    hub.make_room(size);
    let version = hub.advance();
    let channel = hub.channels.get_mut(name).unwrap();
    channel.frames.push_back((timestamp, Arc::new(image)));
    channel.frame_time = Some(timestamp);
    channel.frame_version = version;
    channel.frame_bytes += size;
    channel.published += 1;
    channel.accepted(timestamp);
}

pub(super) fn publish_data(name: &str, timestamp: f64, value: Value, bytes: usize) {
    let mut hub = HUB.lock().unwrap();
    let Some(channel) = hub.channels.get_mut(name) else {
        return;
    };
    if channel.data.is_some() && timestamp <= channel.data_time {
        return;
    }
    while channel.frame_bytes + bytes > MAX_BYTES {
        channel.evict();
    }
    let growth = bytes.saturating_sub(channel.data_bytes);
    hub.make_room(growth);
    let version = hub.advance();
    let channel = hub.channels.get_mut(name).unwrap();
    channel.data = Some(Arc::new(value));
    channel.data_time = timestamp;
    channel.data_version = version;
    channel.data_bytes = bytes;
    channel.accepted(timestamp);
    CHANGED.notify_all();
}

pub(super) fn frame_at(
    name: &str,
    target: f64,
    stale_after: f64,
    hold_last: bool,
) -> Option<(f64, Arc<RgbaImage>)> {
    let hub = HUB.lock().unwrap();
    let channel = hub.channels.get(name)?;
    if !channel.connected && !hold_last {
        return None;
    }
    let i = channel
        .frames
        .partition_point(|(stamp, _)| *stamp <= target);
    let (stamp, image) = channel.frames.get(i.checked_sub(1)?)?;
    (hold_last || target - *stamp <= stale_after).then(|| (*stamp, image.clone()))
}

pub(super) fn names() -> Value {
    let hub = HUB.lock().unwrap();
    json!(hub
        .channels
        .iter()
        .filter(|(_, c)| c.data_version != 0)
        .map(|(name, _)| name)
        .collect::<Vec<_>>())
}

pub(super) fn read(
    name: &str,
    after: i64,
    timeout: Duration,
    control: Option<&Control>,
) -> Result<Value, ScriptError> {
    let deadline = Instant::now() + timeout;
    let mut hub = HUB.lock().unwrap();
    loop {
        if control.is_some_and(Control::cancelled) {
            return Err(ScriptError::Execution(tr!(script_canceled).into()));
        }
        if let Some(channel) = hub
            .channels
            .get(name)
            .filter(|c| c.data_version != 0 && c.data_version > after)
        {
            let (value, version, timestamp, connected) = (
                channel.data.clone(),
                channel.data_version,
                channel.data_time,
                channel.connected,
            );
            drop(hub);
            return Ok(
                json!({"value":value.as_deref(),"version":version,"timestamp":timestamp,"connected":connected}),
            );
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(Value::Null);
        }
        let wait = if control.is_some() {
            remaining.min(POLL)
        } else {
            remaining
        };
        hub = CHANGED.wait_timeout(hub, wait).unwrap().0;
    }
}

pub(super) fn info(name: &str, listener: &Listener) -> Value {
    let hub = HUB.lock().unwrap();
    let channel = hub.channels.get(name);
    let status = channel.filter(|c| c.data_version != 0).map(|c| json!({
        "Name":name,"Connected":c.connected,"BufferedFrames":c.frames.len(),
        "BufferedBytes":c.bytes(),"PublishedFrames":c.published,"DroppedFrames":c.dropped,
        "FrameVersion":c.frame_version,"DataVersion":c.data_version,
        "LastFrameTimestamp":c.frame_time,"LastDataTimestamp":c.data.as_ref().map(|_|c.data_time)
    }));
    json!({
        "Name":name,"Transport":listener.transport,"Endpoint":listener.endpoint,"Format":listener.format,
        "Connected":channel.is_some_and(|c|c.connected),"Packets":channel.map_or(0,|c|c.packets),
        "Timestamp":channel.and_then(|c|c.timestamp),"Error":channel.and_then(|c|c.error.as_deref()),
        "Status":status
    })
}
