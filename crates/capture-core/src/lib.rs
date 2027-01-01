use ritsukage_frame_core::{FramePool, PooledFrame};
use ritsukage_locale::tr;
use ritsukage_timeline_core::{Timeline, TimelineError};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use thiserror::Error;

mod scroll;
pub use scroll::{
    AutomaticScrollController, AutomaticScrollInput, AutomaticScrollInputResult,
    AutomaticScrollState, ScrollAxis, ScrollCapture, ScrollCaptureError, ScrollCaptureResult,
    ScrollImage, ScrollOptions, ScrollStatus,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureCapabilities {
    pub screen: bool,
    pub window: bool,
    pub hdr: bool,
    pub system_audio: bool,
    pub microphone: bool,
}

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("{}", tr!(the_frame_queue_is_closed))]
    QueueClosed,
    #[error("{}", tr!(capture_canceled))]
    Canceled,
    #[error("{}", tr!(recording_source_closed))]
    SourceClosed,
    #[error("{}: {}", tr!(timeline_error), .0)]
    Timeline(#[from] TimelineError),
    #[error("{}: {}", tr!(capture_source_error), .0)]
    Source(String),
}

pub struct BoundedFrameQueue {
    sender: Mutex<Option<mpsc::SyncSender<PooledFrame>>>,
    receiver: Mutex<mpsc::Receiver<PooledFrame>>,
    canceled: AtomicBool,
}

impl BoundedFrameQueue {
    pub fn new(capacity: usize) -> Result<Arc<Self>, CaptureError> {
        if capacity == 0 {
            return Err(CaptureError::QueueClosed);
        }
        let (sender, receiver) = mpsc::sync_channel(capacity);
        Ok(Arc::new(Self {
            sender: Mutex::new(Some(sender)),
            receiver: Mutex::new(receiver),
            canceled: AtomicBool::new(false),
        }))
    }
    pub fn send(&self, mut frame: PooledFrame) -> Result<(), CaptureError> {
        loop {
            if self.canceled.load(Ordering::Acquire) {
                return Err(CaptureError::Canceled);
            }
            let sender = self
                .sender
                .lock()
                .expect("queue mutex poisoned")
                .clone()
                .ok_or(CaptureError::QueueClosed)?;
            match sender.try_send(frame) {
                Ok(()) => return Ok(()),
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    return Err(CaptureError::QueueClosed)
                }
                Err(std::sync::mpsc::TrySendError::Full(returned)) => {
                    frame = returned;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
    }
    pub fn recv(&self) -> Result<PooledFrame, CaptureError> {
        if self.canceled.load(Ordering::Acquire) {
            return Err(CaptureError::Canceled);
        }
        let receiver = self.receiver.lock().expect("queue mutex poisoned");
        loop {
            match receiver.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(frame) => return Ok(frame),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(CaptureError::QueueClosed)
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if self.canceled.load(Ordering::Acquire) {
                        return Err(CaptureError::Canceled);
                    }
                }
            }
        }
    }
    pub fn close(&self) {
        self.sender.lock().expect("queue mutex poisoned").take();
    }
    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
        self.close();
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RecordingStats {
    pub captured: u64,
    pub encoded: u64,
    pub dropped: u64,
    pub peak_pool_in_use: usize,
}

pub trait FrameEncoder: Send + 'static {
    /// The encoder borrows the frame while encoding and then drops the pooled
    /// handle so its backing buffer is returned to the fixed-size pool.
    fn encode(&mut self, frame: PooledFrame) -> Result<(), CaptureError>;
    fn finish(self: Box<Self>) -> Result<(), CaptureError>;
}

pub struct RecordingPipeline {
    pool: FramePool,
    queue: Arc<BoundedFrameQueue>,
    canceled: Arc<AtomicBool>,
    captured: AtomicU64,
}

impl RecordingPipeline {
    pub fn new(pool: FramePool, queue_capacity: usize) -> Result<Self, CaptureError> {
        Ok(Self {
            pool,
            queue: BoundedFrameQueue::new(queue_capacity)?,
            canceled: Arc::new(AtomicBool::new(false)),
            captured: AtomicU64::new(0),
        })
    }
    pub fn pool(&self) -> &FramePool {
        &self.pool
    }
    pub fn queue(&self) -> Arc<BoundedFrameQueue> {
        Arc::clone(&self.queue)
    }
    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::Release);
        self.queue.cancel();
    }
    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::Acquire)
    }
    pub fn submit(&self, frame: PooledFrame) -> Result<(), CaptureError> {
        self.captured.fetch_add(1, Ordering::Relaxed);
        self.queue.send(frame)
    }
    pub fn captured(&self) -> u64 {
        self.captured.load(Ordering::Relaxed)
    }
}

pub struct TimelineRecorder {
    timeline: Mutex<Timeline>,
}

impl TimelineRecorder {
    pub fn new(fps: u32) -> Result<Self, CaptureError> {
        Ok(Self {
            timeline: Mutex::new(Timeline::new(fps)?),
        })
    }
    pub fn push(&self, timestamp_ns: u64, sequence: u64) -> Result<(), CaptureError> {
        self.timeline
            .lock()
            .expect("timeline mutex poisoned")
            .push(timestamp_ns, sequence)
            .map_err(Into::into)
    }
    pub fn snapshot(&self) -> Timeline {
        self.timeline
            .lock()
            .expect("timeline mutex poisoned")
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ritsukage_frame_core::{FrameGeometry, PixelFormat};

    #[test]
    fn bounded_queue_reuses_pool_after_consumer_drop() {
        let pool = FramePool::new(
            FrameGeometry {
                width: 1,
                height: 1,
                format: PixelFormat::Rgba8,
            },
            1,
        )
        .unwrap();
        let pipeline = RecordingPipeline::new(pool.clone(), 1).unwrap();
        let frame = pool.try_acquire(0, 1).unwrap();
        pipeline.submit(frame).unwrap();
        let received = pipeline.queue().recv().unwrap();
        drop(received);
        assert_eq!(pool.available(), 1);
    }

    #[test]
    fn cancellation_stops_submit_immediately() {
        let pool = FramePool::new(
            FrameGeometry {
                width: 1,
                height: 1,
                format: PixelFormat::Rgba8,
            },
            1,
        )
        .unwrap();
        let pipeline = RecordingPipeline::new(pool.clone(), 1).unwrap();
        pipeline.cancel();
        let frame = pool.try_acquire(0, 1).unwrap();
        assert!(matches!(
            pipeline.submit(frame),
            Err(CaptureError::Canceled)
        ));
    }

    #[test]
    fn cancellation_unblocks_a_producer_waiting_on_full_queue() {
        let pool = FramePool::new(
            FrameGeometry {
                width: 1,
                height: 1,
                format: PixelFormat::Rgba8,
            },
            2,
        )
        .unwrap();
        let pipeline = RecordingPipeline::new(pool.clone(), 1).unwrap();
        pipeline.submit(pool.try_acquire(0, 1).unwrap()).unwrap();
        let worker = {
            let queue = pipeline.queue();
            let frame = pool.try_acquire(1, 2).unwrap();
            std::thread::spawn(move || queue.send(frame))
        };
        std::thread::sleep(std::time::Duration::from_millis(5));
        pipeline.cancel();
        assert!(matches!(
            worker.join().unwrap(),
            Err(CaptureError::Canceled)
        ));
    }
}
