//! Playback jitter buffer.
//!
//! Network packets arrive unevenly; the buffer keeps a small cushion so the
//! sound card never runs dry. The cushion adapts:
//!
//! - every underrun (audible gap) makes it bigger,
//! - after a long quiet stretch it shrinks again, to keep latency low,
//! - when the host's sound card clock runs slightly faster than ours, audio
//!   piles up; then one sample per pull is skipped (about 0.4 % faster
//!   playback, inaudible) instead of jumping ahead later.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::{CHANNELS, FRAME_LEN};

/// Cushion at the start (in interleaved samples): 40 ms.
const START: usize = 4 * FRAME_LEN;
const MIN: usize = 3 * FRAME_LEN;
const MAX: usize = 12 * FRAME_LEN;
/// Growth per underrun.
const STEP: usize = 2 * FRAME_LEN;
/// Shrink one frame after this long without an underrun.
const SHRINK_AFTER: Duration = Duration::from_secs(15);
/// Above target + this, playback is sped up slightly.
const DRIFT_SLACK: usize = 3 * FRAME_LEN;
/// Far above the target (e.g. after a stall): drop audio at once.
const HARD_LIMIT: usize = 20 * FRAME_LEN;

pub struct Jitter {
    samples: VecDeque<i16>,
    target: usize,
    primed: bool,
    last_change: Instant,
    pub underruns: u64,
}

impl Jitter {
    pub fn new(now: Instant) -> Self {
        Self {
            samples: VecDeque::new(),
            target: START,
            primed: false,
            last_change: now,
            underruns: 0,
        }
    }

    /// Queue interleaved stereo samples.
    pub fn push(&mut self, samples: &[i16]) {
        self.samples.extend(samples);
        if self.samples.len() > self.target + HARD_LIMIT {
            let excess = self.samples.len() - self.target;
            self.samples.drain(..excess - excess % CHANNELS);
        }
    }

    /// Queued audio in interleaved samples (not counting the device buffer).
    pub fn queued(&self) -> usize {
        self.samples.len()
    }

    /// Current cushion in milliseconds.
    pub fn target_ms(&self) -> u32 {
        (self.target / CHANNELS * 1000 / crate::SAMPLE_RATE as usize) as u32
    }

    /// Take audio for the device. `free`: frames (per channel) the device can
    /// accept now; `playing`: frames (per channel) still queued in the device.
    pub fn pull(&mut self, now: Instant, free: usize, playing: usize, out: &mut Vec<i16>) {
        out.clear();
        let total = self.samples.len() + playing * CHANNELS;
        if !self.primed {
            if total < self.target {
                return;
            }
            self.primed = true;
        }
        if self.samples.is_empty() && playing == 0 {
            // The device ran dry: an audible gap. Build a bigger cushion.
            self.primed = false;
            self.target = (self.target + STEP).min(MAX);
            self.last_change = now;
            self.underruns += 1;
            return;
        }
        if self.target > MIN && now.duration_since(self.last_change) >= SHRINK_AFTER {
            self.target -= FRAME_LEN;
            self.last_change = now;
        }
        if total > self.target + DRIFT_SLACK && self.samples.len() >= CHANNELS {
            self.samples.drain(..CHANNELS);
        }
        let n = free.min(self.samples.len() / CHANNELS) * CHANNELS;
        out.extend(self.samples.drain(..n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: usize = FRAME_LEN / CHANNELS;

    #[test]
    fn waits_for_cushion_then_plays() {
        let t = Instant::now();
        let mut j = Jitter::new(t);
        let mut out = Vec::new();
        j.push(&[1; 2 * FRAME_LEN]);
        j.pull(t, 10 * FRAME, 0, &mut out);
        assert!(out.is_empty(), "not primed yet");
        j.push(&[1; 2 * FRAME_LEN]);
        j.pull(t, 10 * FRAME, 0, &mut out);
        assert_eq!(out.len(), 4 * FRAME_LEN);
    }

    #[test]
    fn underrun_grows_quiet_time_shrinks() {
        let t = Instant::now();
        let mut j = Jitter::new(t);
        let mut out = Vec::new();
        j.push(&[1; START]);
        j.pull(t, 100 * FRAME, 0, &mut out);
        j.pull(t, 100 * FRAME, 0, &mut out); // dry
        assert_eq!(j.underruns, 1);
        assert_eq!(j.target, START + STEP);

        j.push(&[1; START + STEP]);
        j.pull(t + SHRINK_AFTER, FRAME, 0, &mut out);
        assert_eq!(j.target, START + STEP - FRAME_LEN);
    }

    #[test]
    fn drift_skips_samples() {
        let t = Instant::now();
        let mut j = Jitter::new(t);
        let mut out = Vec::new();
        j.push(&[1; START + DRIFT_SLACK + 2 * FRAME_LEN]);
        let before = j.queued();
        j.pull(t, 0, 0, &mut out);
        assert_eq!(j.queued(), before - CHANNELS);
    }

    #[test]
    fn hard_limit_drops_backlog() {
        let mut j = Jitter::new(Instant::now());
        j.push(&vec![1; START + HARD_LIMIT + FRAME_LEN]);
        assert_eq!(j.queued(), START);
    }
}
