//! How long a stream repeats packets to a silent peer (a peer that sleeps): the default six repeats, or a set limit.

use super::timers::{double_rto, single_rto};
use super::*;
use std::time::Duration;
use tokio::time::Instant as TokioInstant;

impl StreamInner {
    /// Sets how long the stream repeats packets without an answer; `None` — six repeats.
    pub(crate) fn set_silence_limit(&mut self, limit: Option<Duration>) {
        if limit == self.silence_limit {
            return;
        }
        self.silence_limit = limit;
        if limit.is_none() {
            // A new series of six: a count above six would end the stream at once.
            self.rto_timeouts = 0;
            self.reset_series();
        }
        let waiting = limit.is_none() || self.rto_timeouts > 0;
        if !waiting || self.outgoing.is_empty() {
            return;
        }
        self.rto_restart = true;
        // Without a processor there is no timer to arm.
        if let Some(tx) = &self.notify_tx {
            let _ = tx.send(StreamNotify::DataQueued);
        }
    }

    /// The limit set by `set_silence_limit`.
    pub(crate) fn silence_limit(&self) -> Option<Duration> {
        self.silence_limit
    }

    /// The peer answered: the next silence starts a new series.
    pub(super) fn reset_series(&mut self) {
        self.unanswered_since = None;
        self.rto_backoff = 0;
    }

    /// Delay of the RTO timer after a firing that is already counted; `None` — give up.
    pub(super) fn next_repeat_pause(&mut self) -> Option<Duration> {
        let now = TokioInstant::now();
        let rto = single_rto(self.rto);
        self.unanswered_since
            .get_or_insert_with(|| now.checked_sub(rto).unwrap_or(now));
        let Some(left) = self.time_left(now) else {
            return (self.rto_timeouts <= MAX_RTO_TIMEOUTS).then(|| double_rto(self.rto));
        };
        if left.is_zero() {
            return None;
        }
        let factor = 1u32.checked_shl(self.rto_backoff).unwrap_or(u32::MAX);
        self.rto_backoff = self.rto_backoff.saturating_add(1);
        let pause = double_rto(self.rto).saturating_mul(factor);
        Some(pause.min(left).min(FAR_FUTURE))
    }

    /// Time until the end of the limit; `None` without a limit.
    fn time_left(&self, now: TokioInstant) -> Option<Duration> {
        let limit = self.silence_limit?;
        let silent = self
            .unanswered_since
            .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        Some(limit.saturating_sub(silent))
    }

    /// One `rto`, but not past the end of the limit.
    fn repeat_after_one_rto(&self) -> Duration {
        let rto = single_rto(self.rto);
        self.time_left(TokioInstant::now())
            .map_or(rto, |left| rto.min(left))
    }

    /// A packet from the peer after long pauses: it is awake, so the next repeat does not wait for the long pause.
    /// Only once per pause growth, so that frequent packets cannot keep the timer from firing.
    pub(super) fn repeat_sooner(&mut self) -> Option<Duration> {
        if self.silence_limit.is_none() || self.rto_backoff == 0 || self.outgoing.is_empty() {
            return None;
        }
        self.rto_backoff = 0;
        Some(self.repeat_after_one_rto())
    }

    /// The RTO timer delay that `set_silence_limit` asked for; taken by the processor.
    pub(super) fn take_rto_restart(&mut self) -> Option<Duration> {
        std::mem::take(&mut self.rto_restart).then(|| self.repeat_after_one_rto())
    }
}

#[cfg(test)]
#[path = "silence_tests.rs"]
mod tests;
