//! Bounded capture of the title's original present-meter intervals.

use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

// Covers more than four minutes at 1000 original presents per second.
const MAX_INTERVALS: usize = 256_000;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static CAPTURE: Mutex<Option<Capture>> = Mutex::new(None);
static LAST_OUTPUT: AtomicU32 = AtomicU32::new(0);

thread_local! {
    // XeSS status and the original-present meter run in the same host call.
    static XESS: Cell<Option<(Instant, u32)>> = const { Cell::new(None) };
}

#[derive(Default)]
struct Output {
    intervals: usize,
    pictures: u64,
    elapsed: f64,
}

impl Output {
    fn record(
        &mut self,
        before: Instant,
        now: Instant,
        elapsed: Duration,
        sample: Option<(Instant, u32)>,
    ) {
        if let Some((stamp, pictures @ 1..=2)) = sample
            && before < stamp
            && stamp <= now
        {
            self.intervals += 1;
            self.pictures += u64::from(pictures);
            self.elapsed += elapsed.as_secs_f64();
        }
    }

    fn fps(&self, intervals: usize) -> Option<f32> {
        // A missing status can correlate with the slowdown. Require complete
        // coverage rather than extrapolating from only the successful frames.
        (intervals >= 30 && self.intervals == intervals && self.elapsed > 0.0)
            .then(|| (self.pictures as f64 / self.elapsed) as f32)
    }
}

struct Capture {
    started: Instant,
    intervals: Vec<f32>,
    overflow: bool,
    output: Output,
}

impl Capture {
    fn record(
        &mut self,
        before: Instant,
        now: Instant,
        elapsed: Duration,
        limit: usize,
        xess: Option<(Instant, u32)>,
    ) {
        if before < self.started || now <= before || self.overflow {
            return;
        }
        if self.intervals.len() == limit {
            self.overflow = true;
            return;
        }
        self.intervals.push(elapsed.as_secs_f32() * 1000.0);
        self.output.record(before, now, elapsed, xess);
    }

    fn finish(self) -> Vec<f32> {
        if self.overflow {
            Vec::new()
        } else {
            self.intervals
        }
    }
}

/// Start a capture, replacing any unfinished capture. The entire sample
/// buffer is reserved here, outside the present path.
pub fn begin() {
    let intervals = Vec::with_capacity(MAX_INTERVALS);
    let mut capture = CAPTURE.lock().unwrap_or_else(|err| err.into_inner());
    *capture = Some(Capture {
        started: Instant::now(),
        intervals,
        overflow: false,
        output: Output::default(),
    });
    crate::bench65::start();
    LAST_OUTPUT.store(0, Ordering::Release);
    ACTIVE.store(true, Ordering::Release);
}

/// End the capture and return complete intervals, in milliseconds.
/// An empty result means capture was inactive, empty, canceled or overflowed.
pub fn finish() -> Vec<f32> {
    end(true)
}

fn end(complete: bool) -> Vec<f32> {
    let mut capture = CAPTURE.lock().unwrap_or_else(|err| err.into_inner());
    ACTIVE.store(false, Ordering::Release);
    let current = capture.take();
    let output = current
        .as_ref()
        .filter(|c| complete && !c.overflow)
        .and_then(|c| c.output.fps(c.intervals.len()));
    LAST_OUTPUT.store(output.map_or(0, f32::to_bits), Ordering::Release);
    if complete {
        current.map_or_else(Vec::new, Capture::finish)
    } else {
        Vec::new()
    }
}

/// End the capture and discard all samples.
pub fn cancel() {
    drop(end(false));
}

/// Estimated output FPS from complete, verified XeSS 2× provider coverage
/// in the most recently finished capture. This measures provider-reported
/// pictures against raw meter time, not display scanout.
pub fn output_fps() -> Option<f32> {
    let bits = LAST_OUTPUT.load(Ordering::Acquire);
    (bits != 0).then(|| f32::from_bits(bits))
}

#[inline]
pub(crate) fn active() -> bool {
    ACTIVE.load(Ordering::Acquire)
}

pub(crate) fn note_xess(pictures: u32) {
    XESS.set(Some((Instant::now(), pictures)));
}

#[inline]
pub(crate) fn record(before: Instant, now: Instant, elapsed: Duration) {
    if !active() {
        return;
    }
    let xess = XESS.take();
    let mut capture = CAPTURE.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(capture) = capture.as_mut() {
        capture.record(before, now, elapsed, MAX_INTERVALS, xess);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_excludes_partial_intervals_and_rejects_overflow() {
        let first = Instant::now();
        let step = Duration::from_millis(16);
        let started = first + step;
        let mut capture = Capture {
            started,
            intervals: Vec::with_capacity(1),
            overflow: false,
            output: Output::default(),
        };
        capture.record(first, first + step * 2, step * 2, 1, None);
        assert!(capture.intervals.is_empty());
        capture.record(started, started, Duration::ZERO, 1, None);
        assert!(capture.intervals.is_empty());
        capture.record(started, started + step, step, 1, None);
        assert_eq!(capture.intervals, [16.0]);
        capture.record(started + step, started + step * 2, step, 1, None);
        assert!(capture.finish().is_empty());
    }

    #[test]
    fn output_requires_complete_coverage_and_uses_confirmed_counts() {
        let before = Instant::now();
        let step = Duration::from_millis(20);
        let now = before + step;
        let mut output = Output::default();
        output.record(before, now, step, Some((before, 2)));
        output.record(before, now, step, Some((now, 3)));
        output.record(before, now, step, Some((now + step, 2)));
        assert_eq!(output.intervals, 0);
        for _ in 0..15 {
            output.record(before, now, step, Some((now, 2)));
            output.record(before, now, step, Some((now, 1)));
        }
        assert_eq!(output.fps(30), Some(75.0));
        assert_eq!(output.fps(31), None);
        assert_eq!(
            Output {
                intervals: 1,
                pictures: 2,
                elapsed: 0.02
            }
            .fps(1),
            None
        );
    }

    #[test]
    fn capture_lifecycle_restarts_and_cancels() {
        let step = Duration::from_millis(20);
        begin();
        let before = Instant::now();
        record(before, before + step, step);
        assert_eq!(finish(), [20.0]);
        assert!(finish().is_empty());

        begin();
        let before = Instant::now();
        record(before, before + step, step);
        cancel();
        assert!(finish().is_empty());

        begin();
        let previous = Instant::now();
        begin();
        record(previous, Instant::now(), step);
        assert!(finish().is_empty());
    }
}
