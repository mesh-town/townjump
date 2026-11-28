//! Bandwidth filter and round accounting.

use super::*;

mod bw_filter {
    use super::*;

    #[test]
    fn probe_rtt_dip_never_becomes_the_max_while_older_samples_are_in_window() {
        // C win_filter_f64.c:38-63: win/4 and win/2 refresh sub-window entries; expiry is `dt > win`.
        let mut f = WindowedMaxFilter::new();
        let path = [
            (10.0, 0),
            (9.0, 4),
            (9.0, 7),
            (2.0, 10),
            (2.0, 11),
            (9.0, 12),
        ];
        let maxes: Vec<f64> = path
            .iter()
            .map(|&(val, round)| {
                f.update(val, round, BBR_BW_FILTER_CYCLES);
                f.get()
            })
            .collect();
        assert_eq!(maxes, [10.0, 10.0, 10.0, 10.0, 9.0, 9.0]);
    }

    #[test]
    fn window_expires_strictly_after_window_rounds() {
        let mut f = WindowedMaxFilter::new();
        f.update(5.0, 0, BBR_BW_FILTER_CYCLES);
        f.update(3.0, 10, BBR_BW_FILTER_CYCLES);
        assert_eq!(f.get(), 5.0, "age 10 is not over a window of 10");
        f.update(3.0, 11, BBR_BW_FILTER_CYCLES);
        assert_eq!(f.get(), 3.0);
    }

    #[test]
    fn app_limited_sample_equal_to_the_max_refreshes_it() {
        // C udx_bbr.c:341: `bw >= bbr_max_bw(stream)`.
        let mut b = BbrState::new(250);
        for k in 1..=12u32 {
            let (delivered, app_limited) = match k {
                1 => (10, false),
                8 => (10, true),
                12 => (5, false),
                _ => (1, true),
            };
            b.update_bw(
                &sample(delivered, 10, 10, 10 * (k - 1), app_limited),
                10 * k,
            );
        }
        assert_eq!(
            b.bw, 1.0,
            "the round-8 sample keeps 1.0 in the window at round 12"
        );
    }
}

mod update_bw_round {
    use super::*;

    /// Filter state at round 5, boundary at 100 delivered.
    fn at_round_5() -> BbrState {
        let mut b = BbrState::new(250);
        b.round_count = 5;
        b.next_rtt_delivered = 100;
        b
    }

    #[test]
    fn discarded_sample_past_the_boundary_does_not_move_the_round() {
        // C udx_bbr.c:322-324: early return before round detection.
        let mut b = at_round_5();
        b.round_start = true;
        b.update_bw(&sample(0, 10, 10, 150, false), 200);
        assert_eq!(b.round_count, 5);
        assert!(!b.round_start);
        assert_eq!(b.next_rtt_delivered, 100);
    }

    #[test]
    fn discarded_sample_keeps_packet_conservation() {
        let mut b = at_round_5();
        b.packet_conservation = true;
        b.update_bw(&sample(0, 10, 10, 150, false), 200);
        assert!(b.packet_conservation);
    }

    #[test]
    fn zero_interval_sample_does_not_move_the_round() {
        let mut b = at_round_5();
        b.packet_conservation = true;
        b.update_bw(&sample(5, 0, 10, 150, false), 200);
        assert_eq!(b.round_count, 5);
        assert!(!b.round_start);
        assert_eq!(b.next_rtt_delivered, 100);
        assert!(b.packet_conservation);
    }

    #[test]
    fn valid_sample_past_the_boundary_opens_round_and_clears_conservation() {
        // C udx_bbr.c:331-335.
        let mut b = at_round_5();
        b.packet_conservation = true;
        b.update_bw(&sample(5, 10, 10, 100, false), 200);
        assert_eq!(b.round_count, 6);
        assert!(b.round_start);
        assert!(!b.packet_conservation);
        assert_eq!(b.next_rtt_delivered, 200);
    }

    #[test]
    fn valid_sample_before_the_boundary_leaves_round_and_conservation() {
        let mut b = at_round_5();
        b.packet_conservation = true;
        b.update_bw(&sample(5, 10, 10, 99, false), 200);
        assert_eq!(b.round_count, 5);
        assert!(!b.round_start);
        assert!(b.packet_conservation);
        assert_eq!(b.next_rtt_delivered, 100);
    }

    #[test]
    fn conserved_window_does_not_grow_until_a_round_opens() {
        let t0 = Instant::now();
        let mut b = full_pipe(t0);
        b.prev_ca_state = CaState::Recovery;
        b.packet_conservation = true;
        b.next_rtt_delivered = 100;
        let rs = sample(10, 10, 250, 50, false);
        let grow = |b: &mut BbrState| {
            b.set_cwnd(&rs, 10, 50, 1.0, 2.0, 250, 20, MSS, CaState::Recovery, 60)
        };
        assert_eq!(grow(&mut b), 50, "conserved: no growth to target");
        b.update_bw(&sample(10, 10, 250, 100, false), 110);
        assert!(!b.packet_conservation);
        assert_eq!(grow(&mut b), 60, "round opened: window grows by acked");
    }

    /// C udx_bbr.c:330 compares with `seq_diff(...) >= 0`: the counters wrap at 2^32, and a plain
    /// `>=` would freeze the round counter for a whole wrap once `delivered` passes u32::MAX.
    #[test]
    fn the_round_boundary_survives_the_counter_wrap() {
        let mut b = at_round_5();
        b.next_rtt_delivered = u32::MAX - 10;

        // Before the boundary, on the far side of the wrap: the round must not open.
        b.update_bw(&sample(5, 10, 10, u32::MAX - 20, false), 7);
        assert_eq!(b.round_count, 5);
        assert!(!b.round_start);
        assert_eq!(b.next_rtt_delivered, u32::MAX - 10);

        // Past the boundary, already wrapped: the round opens.
        b.update_bw(&sample(5, 10, 10, 5, false), 7);
        assert_eq!(b.round_count, 6);
        assert!(b.round_start);
        assert_eq!(b.next_rtt_delivered, 7);
    }
}
