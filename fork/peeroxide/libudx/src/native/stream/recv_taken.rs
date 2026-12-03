//! Bytes the reader took over the last four seconds: the proof that growth by pressure may go above 256 KiB.
//! Four buckets of one second each; a bucket older than four seconds is not counted. No clock inside: time is an argument.
use std::time::Instant;

const BUCKETS: usize = 4;

/// One bucket: the second (since the meter's first byte) it belongs to, and its bytes.
#[derive(Clone, Copy, Debug, Default)]
struct Bucket {
    sec: u64,
    bytes: u64,
}

/// Sliding sum of the bytes the reader took in the last four seconds.
#[derive(Clone, Debug, Default)]
pub(super) struct TakenMeter {
    base: Option<Instant>,
    buckets: [Bucket; BUCKETS],
}

impl TakenMeter {
    fn sec(&self, now: Instant) -> Option<u64> {
        let base = self.base?;
        Some(now.saturating_duration_since(base).as_secs())
    }

    /// The reader took `n` bytes at `now`.
    pub(super) fn add(&mut self, n: usize, now: Instant) {
        let base = *self.base.get_or_insert(now);
        let sec = now.saturating_duration_since(base).as_secs();
        let b = &mut self.buckets[(sec % BUCKETS as u64) as usize];
        if b.sec != sec {
            *b = Bucket { sec, bytes: 0 };
        }
        b.bytes += n as u64;
    }

    /// Bytes taken in the buckets that are less than four seconds old at `now`.
    pub(super) fn sum(&self, now: Instant) -> u64 {
        let Some(cur) = self.sec(now) else {
            return 0;
        };
        self.buckets
            .iter()
            .filter(|b| b.bytes > 0 && b.sec <= cur && cur - b.sec < BUCKETS as u64)
            .map(|b| b.bytes)
            .sum()
    }
}

#[cfg(test)]
#[path = "recv_taken_tests.rs"]
mod tests;
