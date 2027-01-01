use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Condvar, Mutex};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PixelFormat {
    Rgba8,
    Bgra8,
}

impl PixelFormat {
    pub const BYTES_PER_PIXEL: usize = 4;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameGeometry {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

impl FrameGeometry {
    pub fn byte_len(self) -> Result<usize, FrameError> {
        (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|pixels| pixels.checked_mul(PixelFormat::BYTES_PER_PIXEL))
            .ok_or(FrameError::GeometryOverflow)
    }
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("{}", tr!(frame_size_overflow))]
    GeometryOverflow,
    #[error("{}", tr!(frame_buffer_length_mismatch, .actual, .expected))]
    InvalidBufferLength { expected: usize, actual: usize },
    #[error("{}", tr!(frame_pool_empty_capacity))]
    InvalidPoolCapacity,
}

#[derive(Debug, Clone)]
pub struct Frame {
    geometry: FrameGeometry,
    pixels: Vec<u8>,
    timestamp_ns: u64,
    sequence: u64,
}

impl Frame {
    pub fn new(
        geometry: FrameGeometry,
        pixels: Vec<u8>,
        timestamp_ns: u64,
        sequence: u64,
    ) -> Result<Self, FrameError> {
        let expected = geometry.byte_len()?;
        if pixels.len() != expected {
            return Err(FrameError::InvalidBufferLength {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            geometry,
            pixels,
            timestamp_ns,
            sequence,
        })
    }

    pub fn geometry(&self) -> FrameGeometry {
        self.geometry
    }
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }
    pub fn timestamp_ns(&self) -> u64 {
        self.timestamp_ns
    }
    pub fn sequence(&self) -> u64 {
        self.sequence
    }
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }
}

struct PoolInner {
    geometry: FrameGeometry,
    free: Mutex<Vec<Vec<u8>>>,
    available: Condvar,
    max_free: usize,
}

#[derive(Clone)]
pub struct FramePool {
    inner: Arc<PoolInner>,
}

impl FramePool {
    pub fn new(geometry: FrameGeometry, capacity: usize) -> Result<Self, FrameError> {
        if capacity == 0 {
            return Err(FrameError::InvalidPoolCapacity);
        }
        let len = geometry.byte_len()?;
        let mut free = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            free.push(vec![0; len]);
        }
        Ok(Self {
            inner: Arc::new(PoolInner {
                geometry,
                free: Mutex::new(free),
                available: Condvar::new(),
                max_free: capacity,
            }),
        })
    }

    pub fn geometry(&self) -> FrameGeometry {
        self.inner.geometry
    }
    pub fn capacity(&self) -> usize {
        self.inner.max_free
    }
    pub fn available(&self) -> usize {
        self.inner
            .free
            .lock()
            .expect("frame pool mutex poisoned")
            .len()
    }

    pub fn try_acquire(&self, timestamp_ns: u64, sequence: u64) -> Option<PooledFrame> {
        let pixels = self
            .inner
            .free
            .lock()
            .expect("frame pool mutex poisoned")
            .pop()?;
        Some(PooledFrame {
            pool: Arc::clone(&self.inner),
            frame: Some(Frame {
                geometry: self.inner.geometry,
                pixels,
                timestamp_ns,
                sequence,
            }),
        })
    }

    pub fn acquire(&self, timestamp_ns: u64, sequence: u64) -> PooledFrame {
        let mut free = self.inner.free.lock().expect("frame pool mutex poisoned");
        while free.is_empty() {
            free = self
                .inner
                .available
                .wait(free)
                .expect("frame pool mutex poisoned");
        }
        let pixels = free.pop().expect("checked non-empty frame pool");
        PooledFrame {
            pool: Arc::clone(&self.inner),
            frame: Some(Frame {
                geometry: self.inner.geometry,
                pixels,
                timestamp_ns,
                sequence,
            }),
        }
    }
}

pub struct PooledFrame {
    pool: Arc<PoolInner>,
    frame: Option<Frame>,
}

impl PooledFrame {
    pub fn frame(&self) -> &Frame {
        self.frame.as_ref().expect("pooled frame already taken")
    }
    pub fn frame_mut(&mut self) -> &mut Frame {
        self.frame.as_mut().expect("pooled frame already taken")
    }
    pub fn into_frame(mut self) -> Frame {
        self.frame.take().expect("pooled frame already taken")
    }
}

impl Drop for PooledFrame {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take() {
            let mut free = self.pool.free.lock().expect("frame pool mutex poisoned");
            if free.len() < self.pool.max_free {
                free.push(frame.pixels);
                self.pool.available.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> FrameGeometry {
        FrameGeometry {
            width: 2,
            height: 2,
            format: PixelFormat::Rgba8,
        }
    }

    #[test]
    fn rejects_wrong_buffer_size() {
        let error = Frame::new(geometry(), vec![0; 3], 0, 0).unwrap_err();
        assert!(matches!(error, FrameError::InvalidBufferLength { .. }));
    }

    #[test]
    fn pool_reuses_fixed_buffers() {
        let pool = FramePool::new(geometry(), 2).unwrap();
        assert_eq!(pool.available(), 2);
        let first = pool.acquire(0, 1);
        let second = pool.acquire(1, 2);
        assert_eq!(pool.available(), 0);
        drop(first);
        assert_eq!(pool.available(), 1);
        drop(second);
        assert_eq!(pool.available(), 2);
    }

    #[test]
    fn pool_backpressure_is_observable() {
        let pool = FramePool::new(geometry(), 1).unwrap();
        let first = pool.try_acquire(0, 1).unwrap();
        assert!(pool.try_acquire(1, 2).is_none());
        drop(first);
        assert!(pool.try_acquire(1, 2).is_some());
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn four_k_pool_memory_is_bounded_by_capacity() {
        let geometry = FrameGeometry {
            width: 3840,
            height: 2160,
            format: PixelFormat::Rgba8,
        };
        let pool = FramePool::new(geometry, 8).unwrap();
        assert_eq!(pool.capacity(), 8);
        assert_eq!(pool.available(), 8);
        assert_eq!(geometry.byte_len().unwrap(), 33_177_600);
    }
}
