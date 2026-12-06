//! `SentMap` loss marking by RTO, retransmission and route pinning of sent packets.
use super::*;

impl SentMap {
    /// RTO marking (C 1203-1228): the head and all with `time_sent + rack.rtt + reo_wnd < now`, without SACK and not yet lost
    /// (lost ones already wait for retransmission, C 1207-1209). Result — marked numbers ascending.
    pub(in crate::native::stream) fn mark_rto_lost(
        &mut self,
        reo_wnd: Duration,
        now: Instant,
    ) -> Vec<Seq> {
        let wait = self.rack.rtt + reo_wnd;
        let head = self.map.keys().next().copied();
        let lost: Vec<Seq> = self
            .map
            .iter_mut()
            .filter(|(seq, p)| {
                !p.sacked && !p.lost && (Some(**seq) == head || p.time_sent + wait < now)
            })
            .map(|(&seq, p)| {
                p.lost = true;
                self.order.remove(seq, p.time_sent);
                seq
            })
            .collect();
        lost.iter().for_each(|&seq| self.lost_seqs.add(seq));
        self.lost += lost.len() as u32;
        lost
    }

    /// Packets awaiting retransmission (C `retransmit_queue.len`).
    pub(in crate::native::stream) fn lost(&self) -> u32 {
        self.lost
    }

    /// The first number awaiting retransmission after `after` (`None` — from the head), ascending.
    pub(in crate::native::stream) fn first_lost(&self, after: Option<Seq>) -> Option<Seq> {
        self.lost_seqs.first_after(after)
    }

    /// Retransmission of lost `seq` (C `_send_packet` for a retransmission): loss cleared, packet in flight, `resent` += 1.
    /// Result — a copy and "was an MTU probe"; `None` — no such number or it is not lost.
    pub(in crate::native::stream) fn resend(
        &mut self,
        seq: Seq,
        now: Instant,
    ) -> Option<(Vec<u8>, bool)> {
        let pkt = self.map.get_mut(&seq).filter(|p| p.lost)?;
        pkt.lost = false;
        self.lost -= 1;
        self.lost_seqs.remove(seq);
        let before = pkt.packet.len();
        let out = resend_one(pkt, now);
        self.unsacked_bytes -= before - out.0.len();
        self.resent = self.resent.wrapping_add(1);
        self.order.add(seq, now);
        Some(out)
    }

    /// New packet rate snapshot on retransmission (C `udx__rate_pkt_sent` in `_send_packet`); does not touch the counters.
    pub(in crate::native::stream) fn set_rate_info(&mut self, seq: Seq, info: PacketRateInfo) {
        if let Some(pkt) = self.map.get_mut(&seq) {
            pkt.rate_info = Some(info);
        }
    }

    /// Pins the route of a sent packet; a retransmission goes there (`None` — the current remote address).
    pub(in crate::native::stream) fn set_route(&mut self, seq: Seq, addr: Option<SocketAddr>) {
        if let Some(pkt) = self.map.get_mut(&seq) {
            pkt.remote_addr = addr;
        }
    }

    /// Pins `addr` as the route of every sent packet without one (a route change keeps the flight on the old path).
    pub(in crate::native::stream) fn stamp_route(&mut self, addr: SocketAddr) {
        for pkt in self.map.values_mut().filter(|p| p.remote_addr.is_none()) {
            pkt.remote_addr = Some(addr);
        }
    }
}

/// Retransmission of one packet: removes the MTU probe padding, counts the retransmission. Result — a copy of the packet and "was a probe".
fn resend_one(pkt: &mut SentPacket, now: Instant) -> (Vec<u8>, bool) {
    let was_probe = std::mem::take(&mut pkt.is_mtu_probe);
    if was_probe {
        strip_probe_padding(&mut pkt.packet);
    }
    pkt.retransmit_count += 1;
    pkt.time_sent = now;
    (pkt.packet.clone(), was_probe)
}
