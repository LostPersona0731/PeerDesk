//! Simple token bucket for the upload limit.

use std::time::Duration;

use tokio::{sync::Mutex, time::Instant};

pub(crate) struct Bucket {
    bytes_per_sec: f64,
    next_free: Mutex<Instant>,
}

impl Bucket {
    pub(crate) fn new(bytes_per_sec: u64) -> Self {
        Self {
            bytes_per_sec: bytes_per_sec.max(1) as f64,
            next_free: Mutex::new(Instant::now()),
        }
    }

    /// Wait until `size` bytes may be sent.
    pub(crate) async fn take(&self, size: u64) {
        let start = {
            let mut next = self.next_free.lock().await;
            let now = Instant::now();
            // Never bank more than 100 ms of unused budget, to keep bursts small.
            let start = (*next).max(now - Duration::from_millis(100));
            *next = start + Duration::from_secs_f64(size as f64 / self.bytes_per_sec);
            start
        };
        tokio::time::sleep_until(start).await;
    }
}
