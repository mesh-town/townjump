//! When the maintenance packets of a node go out: each on its own timer, or all together on a beat that the
//! owner of the node gives. A device that saves its battery gives a rare beat, so its radio wakes once for all.
//! Not from the JS reference, where every packet has its own timer.
//! Readers: `server::keepalive` (relay pings), `rpc::node_tick` (pings and refresh of the routing table) and
//! `hyperdht::relay::paced` (keepalives of the connections to blind relays).

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;

/// The mode and the number of beats so far. The number only grows: a reader that is busy while the mode goes off and on
/// again must not miss the next beat.
#[derive(Clone, Copy, Default)]
struct Beats {
    on: bool,
    count: u64,
}

/// The mode of a node; own timers at the start.
#[derive(Default)]
pub(crate) struct Pace {
    beats: watch::Sender<Beats>,
}

impl Pace {
    /// Switches between the beat and own timers; the same mode again changes nothing.
    pub(crate) fn set_on_beat(&self, on: bool) {
        self.beats.send_if_modified(|beats| {
            let changes = beats.on != on;
            beats.on = on;
            changes
        });
    }

    /// One beat; nothing with own timers.
    pub(crate) fn beat(&self) {
        self.beats.send_if_modified(|beats| {
            beats.count += u64::from(beats.on);
            beats.on
        });
    }

    /// `None` with own timers.
    pub(crate) fn beats(&self) -> Option<u64> {
        let beats = *self.beats.borrow();
        beats.on.then_some(beats.count)
    }

    pub(crate) fn watch(self: &Arc<Self>) -> PaceWatch {
        let beats = self.beats.subscribe();
        let Beats { on, count } = *beats.borrow();
        PaceWatch {
            beats,
            seen: count,
            mode: on,
            _pace: Arc::clone(self),
        }
    }
}

/// What [`PaceWatch::change`] saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    OnBeat,
    OwnTimers,
    Beat,
}

/// One reader of the pace.
pub(crate) struct PaceWatch {
    beats: watch::Receiver<Beats>,
    /// The number of beats at the last look.
    seen: u64,
    /// The mode that [`Self::change`] told last, at the start the mode of [`Pace::watch`].
    mode: bool,
    /// Keeps the sender: `changed()` never fails.
    _pace: Arc<Pace>,
}

impl PaceWatch {
    pub(crate) fn on_beat(&self) -> bool {
        self.beats.borrow().on
    }

    /// The mode that the next [`Self::change`] compares with.
    pub(crate) fn mode(&self) -> bool {
        self.mode
    }

    /// Ends at the next change of the mode or beat; a change of the mode comes before a beat. Cancel safe.
    pub(crate) async fn change(&mut self) -> Change {
        loop {
            if let Some(change) = self.take_change() {
                return change;
            }
            let _ = self.beats.changed().await;
        }
    }

    fn take_change(&mut self) -> Option<Change> {
        // One look at the state: a switch that comes during the call stays unseen until the next one.
        let now = *self.beats.borrow_and_update();
        if now.on != self.mode {
            self.mode = now.on;
            return Some(match now.on {
                true => Change::OnBeat,
                false => Change::OwnTimers,
            });
        }
        let new = now.count != self.seen;
        self.seen = now.count;
        (now.on && new).then_some(Change::Beat)
    }

    /// Whether there was a beat since the last call; several missed beats count as one.
    fn take_beat(&mut self) -> bool {
        let now = *self.beats.borrow_and_update();
        let new = now.count != self.seen;
        self.seen = now.count;
        now.on && new
    }

    /// Ends at the next beat; never with own timers. Cancel safe.
    pub(crate) async fn beat(&mut self) {
        while !self.take_beat() {
            let _ = self.beats.changed().await;
        }
    }

    /// Ends after `period` with own timers, at the next beat otherwise. A change of the mode starts the wait again.
    pub(crate) async fn due(&mut self, period: Duration) {
        while !self.take_beat() {
            let own_timer = !self.on_beat();
            tokio::select! {
                _ = self.beats.changed() => {}
                () = tokio::time::sleep(period), if own_timer => return,
            }
        }
    }
}

#[cfg(test)]
#[path = "pace_tests.rs"]
mod tests;
