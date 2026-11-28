//! The ACK path hands the stream's `srtt` to the regulator (C `bbr_set_pacing_rate` reads `stream->srtt`, `udx_bbr.c:108-118`).
use super::test_support::{stream_inner, with_sent};
use super::*;
use crate::native::congestion::{BBR_HIGH_GAIN, BBR_PACING_MARGIN_PERCENT};
use crate::native::stream::consts::MAX_PAYLOAD;
use std::time::Duration;

#[test]
fn srtt_reaches_regulator_on_first_ack() {
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 1);
    let sent_at = Instant::now() - Duration::from_millis(100);
    inner.outgoing.set_time_sent(Seq(0), sent_at);
    // A large window: the start-from-RTT rate (cwnd / srtt) exceeds the rate of this ACK's one-packet delivery sample.
    inner.congestion.cwnd = 1000;
    let cwnd = inner.congestion.cwnd;
    inner.apply_acks(1, &[]);
    assert!(inner.srtt > 0);
    let expected = (f64::from(cwnd) / f64::from(inner.srtt)
        * MAX_PAYLOAD as f64
        * BBR_HIGH_GAIN
        * BBR_PACING_MARGIN_PERCENT) as u32;
    assert_eq!(inner.congestion.pacing_bytes_per_ms, expected);
}
