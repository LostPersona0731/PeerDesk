//! Delay-based adaptive bitrate.
//!
//! Every acknowledged frame gives one sample: time from handing the frame to
//! the network until the viewer's ack arrived. On an idle path that is about
//! one RTT plus serialisation. When we send faster than the path can carry,
//! packets queue up somewhere and this delay grows long before anything is
//! lost. So:
//!
//! - delay clearly above the recent minimum: back off to below the measured
//!   delivery rate (multiplicative decrease),
//! - delay near the minimum for a while: probe upwards slowly (additive-ish
//!   increase), never above the configured maximum.
//!
//! Keyframes are much larger than normal frames, so their delay is not used to
//! detect congestion (their bytes still count towards the delivery rate).

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Window for the baseline (minimum) delay.
const BASE_WINDOW: Duration = Duration::from_secs(10);
/// Window for the delivery rate estimate.
const RATE_WINDOW: Duration = Duration::from_secs(1);
/// After a decrease, wait this long before reacting again (lets queues drain).
const DECREASE_HOLD: Duration = Duration::from_millis(400);
/// After a decrease, wait this long before probing upwards.
const INCREASE_HOLD: Duration = Duration::from_secs(2);
/// Minimum time between increases.
const INCREASE_STEP: Duration = Duration::from_millis(500);

pub const MIN_BITRATE_KBPS: u32 = 500;

#[derive(Debug)]
pub struct RateController {
    max_kbps: u32,
    current_kbps: u32,
    delays: VecDeque<(Instant, Duration)>,
    delivered: VecDeque<(Instant, usize)>,
    last_decrease: Option<Instant>,
    last_increase: Option<Instant>,
}

impl RateController {
    /// Start at the maximum: the first congestion signal brings us down fast.
    pub fn new(max_kbps: u32) -> Self {
        let max_kbps = max_kbps.max(MIN_BITRATE_KBPS);
        Self {
            max_kbps,
            current_kbps: max_kbps,
            delays: VecDeque::new(),
            delivered: VecDeque::new(),
            last_decrease: None,
            last_increase: None,
        }
    }

    pub fn current_kbps(&self) -> u32 {
        self.current_kbps
    }

    /// Lowest send-to-ack delay seen recently: about one round trip.
    pub fn base_delay(&self) -> Option<Duration> {
        self.delays.front().map(|(_, d)| *d)
    }

    /// Feed one acknowledged frame. Returns the new target if it changed.
    pub fn on_ack(
        &mut self,
        now: Instant,
        delay: Duration,
        bytes: usize,
        keyframe: bool,
    ) -> Option<u32> {
        self.delivered.push_back((now, bytes));
        while self
            .delivered
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > RATE_WINDOW)
        {
            self.delivered.pop_front();
        }
        if keyframe {
            return None;
        }

        // Monotonic deque: front is the minimum delay inside the window.
        while self.delays.back().is_some_and(|(_, d)| *d >= delay) {
            self.delays.pop_back();
        }
        self.delays.push_back((now, delay));
        while self
            .delays
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > BASE_WINDOW)
        {
            self.delays.pop_front();
        }
        let base = self.delays.front().map_or(delay, |(_, d)| *d);
        let margin = (base / 2).max(Duration::from_millis(15));

        let old = self.current_kbps;
        if delay > base + margin {
            if self
                .last_decrease
                .is_none_or(|t| now.duration_since(t) >= DECREASE_HOLD)
            {
                let mut next = old * 85 / 100;
                if let Some(rate) = self.delivery_kbps(now) {
                    next = next.min(rate * 9 / 10);
                }
                self.current_kbps = next.clamp(MIN_BITRATE_KBPS, self.max_kbps);
                self.last_decrease = Some(now);
            }
        } else if delay <= base + margin / 2
            && self
                .last_decrease
                .is_none_or(|t| now.duration_since(t) >= INCREASE_HOLD)
            && self
                .last_increase
                .is_none_or(|t| now.duration_since(t) >= INCREASE_STEP)
        {
            self.current_kbps = (old + old / 12 + 100).min(self.max_kbps);
            self.last_increase = Some(now);
        }
        (self.current_kbps != old).then_some(self.current_kbps)
    }

    /// Bytes acknowledged over the last second, if we have enough history.
    fn delivery_kbps(&self, now: Instant) -> Option<u32> {
        let (first, _) = self.delivered.front()?;
        let span = now.duration_since(*first);
        if span < RATE_WINDOW / 2 {
            return None;
        }
        let bytes: usize = self.delivered.iter().map(|(_, b)| b).sum();
        Some((bytes as f64 * 8.0 / span.as_secs_f64() / 1000.0) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Simulate 60 fps frames of `frame_kbit` over a link of `link_kbps`
    /// with `rtt`: delay = rtt + queueing.
    fn run(c: &mut RateController, start: Instant, secs: u32, rtt: Duration, link_kbps: u32) {
        let mut queue_ms = 0.0f64;
        for i in 0..secs * 60 {
            let now = start + Duration::from_micros(u64::from(i) * 16_667);
            let frame_bits = f64::from(c.current_kbps()) * 1000.0 / 60.0;
            // Queue grows by what the link cannot carry within one frame time.
            queue_ms += frame_bits / f64::from(link_kbps) - 1000.0 / 60.0;
            queue_ms = queue_ms.max(0.0);
            let delay = rtt + Duration::from_micros((queue_ms * 1000.0) as u64);
            c.on_ack(now, delay, (frame_bits / 8.0) as usize, false);
        }
    }

    #[test]
    fn backs_off_below_link_capacity() {
        let mut c = RateController::new(20_000);
        let t = Instant::now();
        run(&mut c, t, 10, 30 * MS, 8_000);
        let kbps = c.current_kbps();
        assert!((4_000..=9_000).contains(&kbps), "settled at {kbps}");
    }

    #[test]
    fn recovers_when_link_improves() {
        let mut c = RateController::new(20_000);
        let t = Instant::now();
        run(&mut c, t, 10, 30 * MS, 4_000);
        let low = c.current_kbps();
        assert!(low <= 4_500, "low phase {low}");
        run(&mut c, t + Duration::from_secs(10), 30, 30 * MS, 50_000);
        assert_eq!(c.current_kbps(), 20_000);
    }

    #[test]
    fn keyframes_do_not_trigger_backoff() {
        let mut c = RateController::new(10_000);
        let t = Instant::now();
        c.on_ack(t, 20 * MS, 10_000, false);
        assert_eq!(c.on_ack(t + 16 * MS, 300 * MS, 500_000, true), None);
        assert_eq!(c.current_kbps(), 10_000);
    }

    #[test]
    fn high_rtt_alone_is_not_congestion() {
        let mut c = RateController::new(10_000);
        let t = Instant::now();
        run(&mut c, t, 10, 150 * MS, 50_000);
        assert_eq!(c.current_kbps(), 10_000);
    }
}
