use crate::{Command, Options};
use std::time::{Duration, Instant};

pub(super) const MS: u64 = 1_000_000;
const SECOND: u128 = 1_000_000_000;

pub(super) struct Clock {
    fps: u32,
    origin: Instant,
    base: u64,
    previous: u64,
    next: u64,
    limit: u64,
}

#[derive(Debug)]
pub(super) struct Tick {
    pub start: u64,
    pub end: u64,
    pub missed: u64,
    pub stop: bool,
    pub pause: bool,
    pub boundary: Option<Instant>,
}

impl Clock {
    pub fn new(opts: &Options) -> Self {
        Self {
            fps: opts.fps,
            origin: Instant::now(),
            base: 0,
            previous: 0,
            next: 1,
            limit: opts
                .duration_ms
                .map_or(u64::MAX, |ms| ms.max(1).saturating_mul(MS)),
        }
    }

    pub fn resume(&mut self, origin: Instant) {
        self.origin = origin;
        self.base = self.previous;
        self.next = 1;
    }

    fn position(&self, index: u64) -> u64 {
        self.base + (u128::from(index) * SECOND / u128::from(self.fps)) as u64
    }

    pub fn wait_time(&self) -> Duration {
        let target = self.position(self.next).min(self.limit);
        Duration::from_nanos(target - self.base).saturating_sub(self.origin.elapsed())
    }

    pub fn tick(&mut self, at: Instant, command: Option<Command>) -> Tick {
        let elapsed = at.saturating_duration_since(self.origin).as_nanos() as u64;
        let wall = (elapsed + self.base).min(self.limit);
        let stop = command == Some(Command::Stop) || wall == self.limit;
        let pause = !stop && command == Some(Command::Pause);
        // Invert floor(index * SECOND / fps) exactly, including fractional
        // boundaries such as 33,333,333 ns. Never iterate over missed deadlines.
        let n = ((u128::from(wall - self.base + 1) * u128::from(self.fps) - 1) / SECOND) as u64;
        let index = n.max(self.next);
        let end = if pause || stop {
            wall.max(self.previous + MS).min(self.limit)
        } else {
            self.position(index).min(self.limit)
        };
        let stop = stop || end == self.limit;
        let tick = Tick {
            start: self.previous,
            end,
            missed: index - self.next,
            stop,
            pause: pause && !stop,
            boundary: (stop || pause).then(|| self.origin + Duration::from_nanos(end - self.base)),
        };
        self.previous = end;
        self.next = index + 1;
        tick
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_duration_at_fractional_fps_and_slow_encoder() {
        let options = Options {
            fps: 59,
            duration_ms: Some(1000),
            ..Default::default()
        };
        let mut clock = Clock::new(&options);
        let first = clock.tick(
            clock.origin + Duration::from_nanos(1_000_000_000 / 59),
            None,
        );
        assert_eq!((first.start, first.end, first.missed), (0, 16_949_152, 0));
        let late = clock.tick(clock.origin + Duration::from_millis(200), None);
        assert_eq!(
            (late.start, late.end, late.missed),
            (first.end, 186_440_677, 9)
        );
        let end = clock.tick(clock.origin + Duration::from_secs(2), None);
        assert_eq!((end.end, end.missed, end.stop), (1_000_000_000, 47, true));
    }

    #[test]
    fn resume_resets_frame_boundaries_while_preserving_media_time() {
        let mut clock = Clock::new(&Options::default());
        let pause = clock.tick(
            clock.origin + Duration::from_millis(12),
            Some(Command::Pause),
        );
        assert_eq!(pause.end, 12 * MS);
        assert!(pause.pause && !pause.stop);
        clock.resume(Instant::now());
        let next = clock.tick(clock.origin + Duration::from_millis(34), None);
        assert_eq!(
            (next.start, next.end, next.missed),
            (12 * MS, 45_333_333, 0)
        );
        let stop = clock.tick(
            clock.origin + Duration::from_millis(50),
            Some(Command::Stop),
        );
        assert_eq!((stop.start, stop.end, stop.stop), (next.end, 62 * MS, true));
    }
}
