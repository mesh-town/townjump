//! ProbeRtt entry, dwell, cap, and exit scenarios.

use super::*;

mod probe_rtt_exit {
    use super::*;

    #[test]
    fn ack_after_dwell_and_round_restores_prior_cwnd_and_enters_probe_bw() {
        // C udx_bbr.c:442-450: cwnd = max(cwnd, prior_cwnd), then bbr_reset_mode.
        let t0 = Instant::now();
        let t1 = at(t0, 250);
        let mut b = in_probe_rtt(t0, 100);
        let cwnd = ack(&mut b, &sample(4, 250, 250, 100, true), 4, 104, 0, t1);
        assert_eq!(
            cwnd, 104,
            "max(4, 100) + 4 acked, under the 2 x BDP target of 500"
        );
        assert_eq!(b.mode, BbrMode::ProbeBw);
        assert_eq!(b.cycle_index, 4);
        assert_eq!(b.cycle_stamp, Some(t1));
        assert_eq!(b.min_rtt_stamp, Some(t1));
        assert_eq!((b.pacing_gain, b.cwnd_gain), (1.0, BBR_CWND_GAIN));

        let mut b = in_probe_rtt(t0, 20);
        let cwnd = ack(&mut b, &sample(4, 250, 250, 100, true), 30, 104, 0, t1);
        assert_eq!(cwnd, 34, "max never lowers a cwnd above prior_cwnd");
    }

    #[test]
    fn exit_after_rto_returns_to_probe_bw_not_startup() {
        // C bbr_on_rto (udx_bbr.c:609-615) keeps bbr_full_bw_reached, so bbr_reset_mode picks ProbeBw.
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        b.on_rto();
        assert!(b.full_bw_reached);
        ack(
            &mut b,
            &sample(4, 250, 250, 100, true),
            4,
            104,
            0,
            at(t0, 250),
        );
        assert_eq!(b.mode, BbrMode::ProbeBw);
    }

    #[test]
    fn exit_before_full_bw_reached_returns_to_startup_whatever_the_counter() {
        // C udx_bbr.c:313-319: the mode follows bbr_full_bw_reached, not full_bw_count.
        let t0 = Instant::now();
        for count in [1, 2] {
            let mut b = in_probe_rtt(t0, 100);
            b.full_bw_reached = false;
            b.full_bw_count = count;
            let cwnd = ack(
                &mut b,
                &sample(4, 250, 250, 100, true),
                4,
                104,
                0,
                at(t0, 250),
            );
            assert_eq!(b.mode, BbrMode::Startup, "full_bw_count {count}");
            assert_eq!(b.pacing_gain, BBR_HIGH_GAIN);
            assert_eq!(b.cycle_index, 4, "Startup reset leaves the cycle alone");
            assert_eq!(cwnd, 104);
        }
    }

    #[test]
    fn entry_saves_max_of_prior_and_cwnd_and_exit_restores_it() {
        // C udx_bbr.c:481-482 sets the mode before bbr_save_cwnd, whose ProbeRtt branch keeps the max.
        for (prior, restored) in [(120, 124), (0, 84)] {
            let t0 = Instant::now();
            let t1 = at(t0, 10_500);
            let mut b = full_pipe(t0);
            b.prior_cwnd = prior;
            let cwnd = ack(&mut b, &sample(4, 250, 250, 196, true), 80, 200, 3, t1);
            assert_eq!(b.mode, BbrMode::ProbeRtt);
            assert_eq!(cwnd, BBR_CWND_MIN_TARGET);
            let cwnd = ack(
                &mut b,
                &sample(4, 250, 250, 200, true),
                cwnd,
                204,
                0,
                at(t1, 250),
            );
            assert_eq!(b.mode, BbrMode::ProbeBw, "prior {prior}");
            assert_eq!(cwnd, restored, "prior {prior}");
        }
    }
}

mod probe_rtt_dwell {
    use super::*;

    #[test]
    fn stale_min_rtt_stamp_is_not_refreshed_inside_probe_rtt() {
        // C udx_bbr.c:472-476 writes min_rtt_stamp only for a taken sample, 447 on exit.
        let t0 = Instant::now();
        let mut b = full_pipe(t0);
        ack(
            &mut b,
            &sample(4, 250, 0, 196, true),
            40,
            200,
            10,
            at(t0, 10_500),
        );
        assert_eq!(b.mode, BbrMode::ProbeRtt);
        assert_eq!(
            b.probe_rtt_done_stamp, None,
            "inflight 10 > 4 keeps the timer unarmed"
        );
        let t2 = at(t0, 10_550);
        ack(&mut b, &sample(4, 250, 300, 200, true), 4, 204, 10, t2);
        assert_eq!(b.min_rtt_ms, 300, "the expired filter takes any sample");
        assert_eq!(b.min_rtt_stamp, Some(t2));
    }

    #[test]
    fn armed_timer_survives_inflight_above_floor_and_exits() {
        // C udx_bbr.c:494-499: the `else if (probe_rtt_done_time)` branch has no inflight check.
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        ack(
            &mut b,
            &sample(4, 250, 250, 50, true),
            6,
            54,
            6,
            at(t0, 100),
        );
        assert_eq!(b.probe_rtt_done_stamp, Some(t0));
        assert_eq!(b.mode, BbrMode::ProbeRtt);
        ack(
            &mut b,
            &sample(4, 250, 250, 100, true),
            6,
            104,
            6,
            at(t0, 250),
        );
        assert_eq!(b.mode, BbrMode::ProbeBw);
    }

    #[test]
    fn arming_the_timer_starts_a_new_round() {
        // C udx_bbr.c:490-493: next_rtt_delivered = delivered when the timer is armed.
        let t0 = Instant::now();
        let t1 = at(t0, 10);
        let mut b = in_probe_rtt(t0, 100);
        b.probe_rtt_done_stamp = None;
        b.next_rtt_delivered = 50;
        ack(&mut b, &sample(4, 250, 250, 40, true), 4, 120, 3, t1);
        assert_eq!(b.probe_rtt_done_stamp, Some(t1));
        assert_eq!(b.next_rtt_delivered, 120);
        ack(
            &mut b,
            &sample(4, 250, 250, 60, true),
            4,
            130,
            3,
            at(t1, 250),
        );
        assert_eq!(
            b.mode,
            BbrMode::ProbeRtt,
            "dwell is over but the round is not"
        );
        ack(
            &mut b,
            &sample(4, 250, 250, 120, true),
            4,
            140,
            3,
            at(t1, 260),
        );
        assert_eq!(b.mode, BbrMode::ProbeBw);
    }
}

mod probe_rtt_cwnd_cap {
    use super::*;

    #[test]
    fn recovery_entry_inside_probe_rtt_keeps_floor_cwnd() {
        // C udx_bbr.c:247-249: the ProbeRtt cap sits after `done:`, past every early exit.
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        let rs = sample(4, 250, 250, 50, true);
        let (cwnd, _, _) = b.on_ack(&rs, 4, 40, MSS, 54, 0, 4, CaState::Recovery, at(t0, 10));
        assert_eq!(
            cwnd, BBR_CWND_MIN_TARGET,
            "packet conservation alone gives 4 + 4"
        );
    }

    #[test]
    fn ack_without_delivery_inside_probe_rtt_keeps_floor_cwnd() {
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        let cwnd = ack(&mut b, &RateSample::default(), 40, 100, 4, at(t0, 10));
        assert_eq!(
            cwnd, BBR_CWND_MIN_TARGET,
            "the rs.delivered == 0 exit alone keeps 40"
        );
    }
}

mod probe_rtt_exit_on_transmit {
    use super::*;

    #[test]
    fn app_limited_transmit_exits_once_dwell_is_over() {
        // C udx_bbr.c:134-148: app-limited transmit in ProbeRtt runs bbr_check_probe_rtt_done.
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        b.on_transmit_start(false, MSS, 10, at(t0, 300));
        assert_eq!(b.mode, BbrMode::ProbeRtt, "not app-limited: no check");
        b.on_transmit_start(true, MSS, 10, at(t0, 100));
        assert_eq!(b.mode, BbrMode::ProbeRtt, "dwell 100 ms is not over 200 ms");
        b.on_transmit_start(true, MSS, 10, at(t0, 250));
        assert_eq!(b.mode, BbrMode::ProbeBw);
        assert_eq!(b.cycle_index, 4);
    }

    #[test]
    fn cwnd_comes_back_on_the_next_ack() {
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        b.on_transmit_start(true, MSS, 10, at(t0, 250));
        let cwnd = ack(
            &mut b,
            &sample(4, 250, 250, 50, true),
            4,
            54,
            0,
            at(t0, 260),
        );
        assert_eq!(cwnd, 104, "max(4, 100) + 4 acked");
    }

    #[test]
    fn loss_before_that_ack_saves_the_restored_cwnd() {
        // C restores at once (udx_bbr.c:442-450), so bbr_save_cwnd on loss sees prior_cwnd.
        let t0 = Instant::now();
        let mut b = in_probe_rtt(t0, 100);
        b.on_transmit_start(true, MSS, 10, at(t0, 250));
        b.save_cwnd(4);
        assert_eq!(b.mode, BbrMode::ProbeBw);
        assert_eq!(b.prior_cwnd, 100);
    }
}

/// An RTO while in ProbeRtt with a shrunken window must not lower the saved window
/// (C `bbr_save_cwnd`: in ProbeRtt or after a loss the saved value only grows).
#[test]
fn rto_in_probe_rtt_keeps_saved_cwnd() {
    let t0 = Instant::now();
    let mut b = in_probe_rtt(t0, 30);
    // ProbeRtt pins the window at 4 packets; the controller saves it on RTO, then notifies BBR.
    b.save_cwnd(4);
    b.on_rto();
    assert_eq!(b.prior_cwnd, 30, "saved window must not shrink in ProbeRtt");
    assert_eq!(b.mode, BbrMode::ProbeRtt);
    // A second RTO in a row keeps it too.
    b.save_cwnd(1);
    b.on_rto();
    assert_eq!(b.prior_cwnd, 30);
}
