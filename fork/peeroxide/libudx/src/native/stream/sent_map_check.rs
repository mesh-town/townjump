//! Debug cross-checks of the `SentMap` counters and indexes against a walk of the map.
use super::*;

impl SentMap {
    /// Cross-check of the counters against a map walk. `debug_assert_eq!` — the walk is not computed in release.
    pub(in crate::native::stream) fn debug_check(&self) {
        debug_assert_eq!(
            (self.inflight(), self.sacked, self.lost, self.highest_sacked),
            self.recount(),
            "outgoing counters diverged from the packet flags"
        );
        debug_assert_eq!(
            self.unsacked_bytes,
            self.recount_bytes(),
            "unsacked_bytes diverged from the lengths of packets without SACK"
        );
        self.debug_check_order();
        let map = &self.map;
        self.unsacked.debug_check(
            map.iter().filter(|(_, p)| !p.sacked).map(|(&s, _)| s),
            "unsacked",
        );
        self.lost_seqs.debug_check(
            map.iter().filter(|(_, p)| p.lost).map(|(&s, _)| s),
            "lost_seqs",
        );
        debug_assert_eq!(self.unsacked.len(), map.len() - self.sacked as usize);
        debug_assert_eq!(self.lost_seqs.len(), self.lost as usize);
    }

    /// The same four values by walking the map: `inflight` and the highest SACK — as they were computed before the counters.
    pub(in crate::native::stream) fn recount(&self) -> (u32, u32, u32, Option<Seq>) {
        let count =
            |keep: fn(&SentPacket) -> bool| self.map.values().filter(|p| keep(p)).count() as u32;
        let highest = self
            .map
            .iter()
            .filter(|(_, p)| p.sacked)
            .map(|(&seq, _)| seq)
            .max();
        (
            count(|p| !p.sacked && !p.lost),
            count(|p| p.sacked),
            count(|p| p.lost),
            highest,
        )
    }

    /// Sum of lengths of packets without SACK by walking the map.
    pub(in crate::native::stream) fn recount_bytes(&self) -> usize {
        let unsacked = self.map.values().filter(|p| !p.sacked);
        unsacked.map(|p| p.packet.len()).sum()
    }
}
