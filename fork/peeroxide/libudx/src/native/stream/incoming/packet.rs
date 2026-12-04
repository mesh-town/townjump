// JS: libudx/src/udx.c
//! Branch of `process_incoming` for one received packet: header, firewall gate, relay, ACK/SACK, data, DESTROY.

use super::super::send_step::{AckKick, ack_kick, kick_by_timer, send_step};
use super::*;

impl ProcessorLoop {
    /// One packet through all stages; `Err(Done::Skip)` drops it, `Err(Done::Stop)` ends the loop.
    pub(super) async fn on_packet(&mut self, mut packet: IncomingPacket, depth: usize) -> Step {
        let zt0 = diag::mode().z.then(Instant::now);
        self.note_rx(&packet, zt0, depth);

        // ── Header decode (early — defense in depth) ─────────
        // The socket-layer demux (`UdxSocket::ensure_recv_loop`) only
        // routes packets whose header magic+version pass `Header::decode`,
        // so reaching this point implies a well-formed UDX header. We
        // re-decode here regardless: it is cheap (a 20-byte parse), it
        // makes the firewall-hook gate immediately below independent of
        // the socket-layer contract, and it lets the gate inspect the
        // first packet's flag bits before committing the 4-tuple.
        let header = match Header::decode(&packet.data) {
            Ok(h) => h,
            Err(_) => return Err(Done::Skip),
        };

        self.firewall_gate(&packet, &header)?;

        if !path::path_gate(&self.inner, packet.addr) {
            return Err(Done::Skip);
        }

        self.relay_fast_path(&mut packet).await?;

        tracing::trace!(
            flags = header.type_flags,
            seq = header.seq,
            ack = header.ack,
            data_offset = header.data_offset,
            "process_incoming: received packet"
        );

        // D3: reply ACK and exit before window, ack, SACK and data (JS: udx.c:process_packet)
        if header.has_flag(FLAG_HEARTBEAT) {
            self.reply_heartbeat();
            return Ok(());
        }

        let kick_pacing = self.process_acks(&header, &packet);
        self.finish_data(&header, &packet).await?;
        path::note_direct(
            &mut self.inner.lock().unwrap_or_else(|e| e.into_inner()),
            &header,
            packet.addr,
        );
        self.on_destroy(&header)?;
        self.finish_ack(zt0, kick_pacing).await
    }

    /// Z: queue delay and depth of the receive channel (only under `UDX_DIAG=z`).
    fn note_rx(&self, packet: &IncomingPacket, zt0: Option<Instant>, depth: usize) {
        if let (Some(stamp), Some(now)) = (packet.stamp, zt0) {
            let delay = now.saturating_duration_since(stamp).as_micros() as u64;
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .zp
                .note_rx(delay, depth);
        }
    }

    // ── Firewall hook: single-fire 4-tuple commit ────────────
    // NOTE: this hook is single-fire (`FnOnce`) to match the Node
    // Hyperswarm reference. A re-armable variant (`Fn`, fired on every
    // unknown-source packet) would let the stream re-bind its 4-tuple
    // mid-stream — useful for NAT rebinding (when a NAT's external
    // mapping for the local port changes during a long-lived connection,
    // typically after an idle period or under aggressive NAT self.timers)
    // and for follow-the-mobile-peer scenarios (a peer that roams
    // between networks/interfaces without tearing the stream down).
    // We don't ship that variant today — the reference doesn't, and
    // rebinding mid-stream has subtle interactions with congestion
    // control, RTT estimation, and the secret-stream cipher state. If
    // we ever need it, add a sibling `set_firewall_hook_rearmable` that
    // takes an `Fn` and re-arms after each fire; do NOT change this
    // method's signature.
    fn firewall_gate(&self, packet: &IncomingPacket, header: &Header) -> Step {
        let is_connected = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .connected;
        if !is_connected {
            // Defense in depth: drop implausible first packets
            // without firing the hook. Leaves the hook armed for
            // the legitimate first arrival. UDX header magic+version
            // are already enforced by the socket demux; here we
            // additionally reject flag combinations that cannot
            // legitimately begin a fresh stream.
            if !is_plausible_first_packet(header) {
                tracing::debug!(
                    addr = ?packet.addr,
                    flags = header.type_flags,
                    "firewall hook: dropping implausible first packet (hook left armed)"
                );
                return Err(Done::Skip);
            }
            let hook_and_socket = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.firewall_hook.take().zip(guard.firewall_socket.take())
            };
            match hook_and_socket {
                Some((hook, sock)) => {
                    if hook(&sock, packet.addr.port(), packet.addr.ip()) {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.remote_addr = Some(packet.addr);
                        guard.apply_link_mtu(super::link_mtu::link_mtu(packet.addr));
                        guard.connected = true;
                        // Patch any packets queued before the hook fired
                        // (they were staged with the 0.0.0.0:0 sentinel).
                        let sentinel: std::net::SocketAddr = "0.0.0.0:0".parse().unwrap();
                        guard.send_queue.readdress(sentinel, packet.addr);
                        if let Some(ref tx) = guard.notify_tx {
                            let _ = tx.send(StreamNotify::DataQueued);
                        }
                        tracing::debug!(addr = ?packet.addr, "firewall hook: accepted");
                    } else {
                        tracing::debug!(addr = ?packet.addr, "firewall hook: rejected");
                        return Err(Done::Stop);
                    }
                }
                None => return Err(Done::Skip),
            }
        }
        Ok(())
    }

    // ── Relay fast-path ──────────────────────────────
    //
    // Deliberately placed *after* the firewall-hook gate above,
    // not before it: a relay-bridged stream is typically wired
    // up with both `set_firewall_hook` (to learn its own real
    // 4-tuple from the first packet its owner sends) and
    // `relay_to` (to forward everything to its paired stream)
    // configured before any packets arrive. If this fast-path
    // ran first unconditionally, it would `continue` past the
    // firewall-hook gate on every packet forever — the hook
    // would never fire, `remote_addr`/`connected` would never
    // be set, and (since the *destination* stream in a pair has
    // the exact same problem simultaneously) neither side of a
    // relayed pairing could ever adopt its real address, so
    // nothing would ever forward (both
    // ends of a blind-relay pairing would retransmit until RTO
    // exhaustion with zero bytes ever bridged). Running the
    // hook gate first lets the triggering packet commit this
    // stream's 4-tuple, and *this same packet* still gets
    // relayed below rather than being absorbed into normal
    // (unread) stream processing.
    async fn relay_fast_path(&self, packet: &mut IncomingPacket) -> Step {
        if let Some(dest) = relay_path::pick_dest(&self.inner) {
            let mut fwd = std::mem::take(&mut packet.data);
            relay_path::forward(&dest, &mut fwd).await;
            if fwd.len() > 2 && fwd[2] & FLAG_DESTROY != 0 {
                tracing::debug!("relay: DESTROY received, closing relay stream");
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(tx) = guard.close_tx.take() {
                    let _ = tx.send(());
                }
                return Err(Done::Stop);
            }
            return Err(Done::Skip);
        }
        Ok(())
    }

    fn reply_heartbeat(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.zr_tick();
        send_ack(&guard);
    }

    /// ACK + SACK processing; returns the `kick_pacing` flag of the outcome.
    fn process_acks(&mut self, header: &Header, packet: &IncomingPacket) -> bool {
        let sacks = incoming_sacks(header, &packet.data);
        let outcome = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let acked_before = guard.remote_acked;
            let end_pending = guard.end_seq.is_some() && !guard.end_acked;
            let outcome = guard.on_ack_packet(header.ack, header.recv_window, &sacks);
            if end_pending
                && self
                    .last_endwait
                    .is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
            {
                self.last_endwait = Some(Instant::now());
                tracing::debug!(target: "udx::endwait", local_id = self.local_id, ack = header.ack, remote_acked_before = acked_before, remote_acked_after = guard.remote_acked, outgoing = guard.outgoing.len(), flags = header.type_flags, addr = ?packet.addr, "packet while our END pending");
            }
            outcome
        };
        for tx in outcome.completed.into_iter().flatten() {
            let _ = tx.send(Ok(()));
        }
        if let Some(w) = outcome.writer {
            w.wake();
        }
        if let Some(d) = outcome.rto_timer {
            self.timers.arm_rto(d);
        }
        if let Some(d) = outcome.zwp_timer {
            self.timers.arm_zwp(d);
        }
        if let Some(d) = outcome.reo_timer {
            self.timers.arm_reo(d);
        }
        if outcome.end_acked {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.ack_confirmed_end(header.type_flags); // D8: final state packet
        }
        outcome.kick_pacing
    }

    /// Data stage; a finished receive side sends DESTROY and ends the loop.
    async fn finish_data(&self, header: &Header, packet: &IncomingPacket) -> Step {
        if receive::handle_data_packet(&self.inner, header, &packet.data).is_break() {
            let destroy = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .destroy_packet();
            if let Some((udp, addr, bytes)) = destroy {
                let _sent = crate::native::tx_err::send_counted(&udp, &bytes, addr, "closed").await;
            }
            return Err(Done::Stop);
        }

        Ok(())
    }

    /// A DESTROY from the peer ends the stream and the loop.
    fn on_destroy(&self, header: &Header) -> Step {
        if header.has_flag(FLAG_DESTROY) {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.connected = false;
            let _ = guard.read_tx.send(StreamEvent::End);
            if let Some(tx) = guard.close_tx.take() {
                let _ = tx.send(());
            }
            return Err(Done::Stop);
        }
        Ok(())
    }

    /// Tail of the packet: diagnostics, ACK-driven send step, end of a draining processor.
    async fn finish_ack(&mut self, zt0: Option<Instant>, kick_pacing: bool) -> Step {
        if let Some(t0) = zt0 {
            let us = t0.elapsed().as_micros() as u64;
            diag::ack_proc(us);
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .zp
                .note_ack_proc(us);
        }
        match ack_kick(kick_pacing, fix::mode().ackstep) {
            AckKick::None => {}
            AckKick::Timer => kick_by_timer(&mut self.timers),
            AckKick::Inline => {
                if diag::mode().z {
                    diag::step_inline();
                }
                if send_step(&self.inner, &mut self.timers, self.shutting_down)
                    .await
                    .is_break()
                {
                    return Err(Done::Stop);
                }
            }
        }
        // The ACK that clears the last sent packet (our END) ends a processor that is shutting down.
        if self.shutting_down && send_step::drained(&self.inner) {
            return Err(Done::Stop);
        }
        Ok(())
    }
}
