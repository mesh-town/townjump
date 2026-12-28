// JS: libudx/src/udx.c
//! Incoming packet processor `process_incoming` (reliability engine); related — `acks.rs`, `receive.rs`, `wire.rs`.
//! The loop state is `ProcessorLoop`; the packet branch is in `packet.rs`, the other branches are methods here.

use super::send_step::{
    LoopTimers, drain_notifies, kick_by_timer, log_rto_failure, notify_step, send_step,
};
use super::*;

mod packet;

// ── Processor task (reliability engine) ──────────────────────────────────────

/// How a branch of the loop ends: `Skip` goes on to the next event, `Stop` leaves the loop.
#[derive(Debug, PartialEq, Eq)]
enum Done {
    Skip,
    Stop,
}

/// Result of a branch: `Ok` goes on to the next event.
type Step = std::result::Result<(), Done>;

/// State of the processor loop that its branches share.
struct ProcessorLoop {
    inner: Arc<Mutex<StreamInner>>,
    local_id: u32,
    started: Instant,
    last_endwait: Option<Instant>,
    shutting_down: bool,
    timers: LoopTimers,
}

pub(super) async fn process_incoming(
    inner: Arc<Mutex<StreamInner>>,
    mut incoming_rx: mpsc::UnboundedReceiver<IncomingPacket>,
    mut notify_rx: mpsc::UnboundedReceiver<StreamNotify>,
    local_id: u32,
) {
    let mut lp = ProcessorLoop::new(inner, local_id);

    loop {
        let done = tokio::select! {
            packet = incoming_rx.recv() => {
                let Some(packet) = packet else { break };
                lp.on_packet(packet, incoming_rx.len()).await
            }
            Some(notify) = notify_rx.recv() => lp.on_notify(notify, &mut notify_rx).await,
            _ = &mut lp.timers.pacing => lp.on_pacing().await,
            _ = &mut lp.timers.rto => lp.on_rto(),
            _ = &mut lp.timers.reo => lp.on_reo(),
            _ = &mut lp.timers.zwp => lp.on_zwp(),
            _ = &mut lp.timers.ack => lp.on_ack_hold(),
        };
        if done == Err(Done::Stop) {
            break;
        }
    }

    let mut guard = lp.inner.lock().unwrap_or_else(|e| e.into_inner());
    guard.flush_held_ack();
    guard.terminate();
}

impl ProcessorLoop {
    fn new(inner: Arc<Mutex<StreamInner>>, local_id: u32) -> Self {
        Self {
            inner,
            local_id,
            started: Instant::now(),
            last_endwait: None,
            shutting_down: false,
            timers: LoopTimers::new(),
        }
    }

    async fn on_notify(
        &mut self,
        notify: StreamNotify,
        notify_rx: &mut mpsc::UnboundedReceiver<StreamNotify>,
    ) -> Step {
        self.shutting_down |= drain_notifies(notify, notify_rx);
        if abort::take_abort(&self.inner).await {
            return Err(Done::Stop);
        }
        let restart = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_rto_restart();
        if let Some(after) = restart {
            self.timers.arm_rto(after);
        }
        if notify_step(&self.inner, &mut self.timers, self.shutting_down)
            .await
            .is_break()
        {
            return Err(Done::Stop);
        }
        Ok(())
    }

    async fn on_pacing(&mut self) -> Step {
        if diag::mode().z {
            diag::step_src(self.timers.by_kick);
            if let Some(at) = self.timers.kick_at.take().filter(|_| self.timers.by_kick) {
                diag::kick_to_step(at.elapsed().as_micros() as u64);
            }
        }
        if send_step(&self.inner, &mut self.timers, self.shutting_down)
            .await
            .is_break()
        {
            return Err(Done::Stop);
        }
        Ok(())
    }

    fn on_rto(&mut self) -> Step {
        let next = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_rto_fire_logged(self.local_id);
        let Some(next) = next else {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            log_rto_failure(
                &guard,
                self.local_id,
                self.shutting_down,
                self.started.elapsed(),
            );
            // The reader must not wait forever on a dead stream (as after a DESTROY, it gets a reset).
            guard.end_reader_with_reset();
            // No DESTROY here, like the reference: it closes the stream with ETIMEDOUT and sends nothing
            // (udx.c:1197-1200). A late packet of the peer meets the tombstone (`linger.rs`), which answers it with DESTROY.
            return Err(Done::Stop);
        };
        self.timers.arm_rto(next);
        kick_by_timer(&mut self.timers);
        Ok(())
    }

    fn on_reo(&mut self) -> Step {
        self.timers.arm_reo(FAR_FUTURE);
        let resend = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_reo_fire();
        if resend {
            kick_by_timer(&mut self.timers);
        }
        Ok(())
    }

    fn on_zwp(&mut self) -> Step {
        let next = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_zwp_fire();
        self.timers.arm_zwp(next);
        Ok(())
    }

    fn on_ack_hold(&mut self) -> Step {
        let left = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_ack_timer(tokio::time::Instant::now());
        self.timers.arm_ack(left);
        Ok(())
    }

    /// A DATA packet was received: starts the timer when its ACK is the first one held.
    fn watch_held_ack(&mut self) {
        if self.timers.ack_armed {
            return;
        }
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let due = guard.ack_hold.due_in(tokio::time::Instant::now());
        drop(guard);
        if due.is_some() {
            self.timers.arm_ack(due);
        }
    }
}

#[cfg(test)]
#[path = "incoming_tests.rs"]
mod tests;
