use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timestamp {
    pub elapsed_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineFrame {
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub duration_ns: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GifQuantizer {
    accumulated_ms: u64,
    emitted_cs: u64,
}

impl GifQuantizer {
    pub fn for_fps(fps: u32) -> Result<Self, TimelineError> {
        if !(1..=100).contains(&fps) {
            return Err(TimelineError::InvalidFps(fps));
        }
        Ok(Self {
            accumulated_ms: 0,
            emitted_cs: 0,
        })
    }

    pub fn push_delay_ms(&mut self, milliseconds: u64) -> u64 {
        self.accumulated_ms = self.accumulated_ms.saturating_add(milliseconds.max(1));
        // GIF stores delays in centiseconds. Round the cumulative timeline so
        // individual frames never accumulate fractional-time drift. A frame
        // delay of zero is invalid for the formats we target, so advance by at
        // least one centisecond when the rounded target has not moved yet.
        let target = ((self.accumulated_ms + 5) / 10).max(1);
        let next = target.max(self.emitted_cs.saturating_add(1));
        let delay = next.saturating_sub(self.emitted_cs);
        self.emitted_cs = next;
        delay
    }

    pub fn total_centiseconds(&self) -> u64 {
        self.emitted_cs
    }
}

pub fn split_delay_ms(milliseconds: u64) -> Vec<u16> {
    let mut remaining = milliseconds.max(1);
    let mut result = Vec::new();
    while remaining > 655_350 {
        result.push(65_535);
        remaining -= 655_350;
    }
    let final_delay = remaining.div_ceil(10).clamp(1, 65_535);
    result.push(final_delay as u16);
    result
}

/// Split a duration expressed in milliseconds into APNG/WebP-safe chunks.
pub fn split_duration_ms(milliseconds: u64) -> Vec<u16> {
    let mut remaining = milliseconds.max(1);
    let mut result = Vec::new();
    while remaining > u16::MAX as u64 {
        result.push(u16::MAX);
        remaining -= u16::MAX as u64;
    }
    result.push(remaining as u16);
    result
}
#[derive(Debug, Error)]
pub enum TimelineError {
    #[error("{}", tr!(timeline_input_fps_out_of_range, .0))]
    InvalidFps(u32),
    #[error("{}", tr!(timeline_timestamps_out_of_order))]
    NonMonotonicTimestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PauseState {
    Running,
    Paused,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    fps: u32,
    frames: Vec<TimelineFrame>,
    pause_state: PauseState,
    pause_started_ns: Option<u64>,
    paused_total_ns: u64,
    dropped_frames: u64,
}

impl Timeline {
    pub fn new(fps: u32) -> Result<Self, TimelineError> {
        if !(1..=100).contains(&fps) {
            return Err(TimelineError::InvalidFps(fps));
        }
        Ok(Self {
            fps,
            frames: Vec::new(),
            pause_state: PauseState::Running,
            pause_started_ns: None,
            paused_total_ns: 0,
            dropped_frames: 0,
        })
    }
    pub fn fps(&self) -> u32 {
        self.fps
    }
    pub fn frames(&self) -> &[TimelineFrame] {
        &self.frames
    }
    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
    pub fn pause_state(&self) -> PauseState {
        self.pause_state
    }
    pub fn pause(&mut self, timestamp_ns: u64) {
        if self.pause_state == PauseState::Running {
            self.pause_state = PauseState::Paused;
            self.pause_started_ns = Some(timestamp_ns);
        }
    }
    pub fn resume(&mut self, timestamp_ns: u64) {
        if self.pause_state == PauseState::Paused {
            self.paused_total_ns = self.paused_total_ns.saturating_add(
                timestamp_ns.saturating_sub(self.pause_started_ns.take().unwrap_or(timestamp_ns)),
            );
            self.pause_state = PauseState::Running;
        }
    }
    pub fn push(&mut self, timestamp_ns: u64, sequence: u64) -> Result<(), TimelineError> {
        if self.pause_state == PauseState::Paused {
            self.dropped_frames = self.dropped_frames.saturating_add(1);
            return Ok(());
        }
        if let Some(previous) = self.frames.last() {
            if timestamp_ns < previous.timestamp_ns {
                return Err(TimelineError::NonMonotonicTimestamp);
            }
        }
        let duration_ns = self
            .frames
            .last()
            .map(|previous| timestamp_ns.saturating_sub(previous.timestamp_ns))
            .unwrap_or_else(|| Duration::from_secs_f64(1.0 / self.fps as f64).as_nanos() as u64);
        self.frames.push(TimelineFrame {
            sequence,
            timestamp_ns,
            duration_ns,
        });
        Ok(())
    }
    pub fn effective_duration_ns(&self, stop_timestamp_ns: u64) -> u64 {
        let start = self
            .frames
            .first()
            .map(|frame| frame.timestamp_ns)
            .unwrap_or(stop_timestamp_ns);
        stop_timestamp_ns
            .saturating_sub(start)
            .saturating_sub(self.paused_total_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantizes_cumulative_gif_time_without_drift() {
        let mut quantizer = GifQuantizer::for_fps(60).unwrap();
        let values: Vec<_> = (0..6).map(|_| quantizer.push_delay_ms(16)).collect();
        assert_eq!(values, vec![2, 1, 2, 1, 2, 2]);
        assert!(values.iter().all(|value| *value > 0));
        assert_eq!(quantizer.total_centiseconds(), 10);
    }

    #[test]
    fn splits_long_delay_into_gif_ranges() {
        let values = split_delay_ms(700_000);
        assert_eq!(values, vec![65_535, 4_465]);
        assert!(values.iter().all(|value| u32::from(*value) <= 65_535));
    }

    #[test]
    fn pause_drops_frames_and_excludes_pause_duration() {
        let mut timeline = Timeline::new(30).unwrap();
        timeline.push(0, 1).unwrap();
        timeline.pause(1_000);
        timeline.push(2_000, 2).unwrap();
        timeline.resume(3_000);
        timeline.push(4_000, 3).unwrap();
        assert_eq!(timeline.dropped_frames(), 1);
        assert_eq!(timeline.effective_duration_ns(5_000), 3_000);
    }

    #[test]
    fn accepts_requested_frame_rate_range() {
        for fps in [24, 30, 48, 50, 60, 100] {
            let timeline = Timeline::new(fps).expect("supported frame rate");
            assert_eq!(timeline.fps(), fps);
        }
        for fps in [0, 101, u32::MAX] {
            assert!(Timeline::new(fps).is_err());
        }
    }

    #[test]
    fn preserves_short_and_long_delay_chunks() {
        for delay in [1, 20, 33, 34, 70_000] {
            let chunks = split_duration_ms(delay);
            assert!(!chunks.is_empty());
            assert_eq!(chunks.iter().map(|v| u64::from(*v)).sum::<u64>(), delay);
            assert!(chunks.iter().all(|v| *v > 0));
        }
        assert_eq!(split_delay_ms(1), vec![1]);
        assert_eq!(split_delay_ms(20), vec![2]);
        assert_eq!(split_delay_ms(700_000), vec![65_535, 4_465]);
    }
}
