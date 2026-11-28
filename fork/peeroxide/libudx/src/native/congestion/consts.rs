/// BBR cycle length.
pub(crate) const BBR_CYCLE_LEN: u32 = 8;
/// Number of cycles used by the bandwidth filter.
pub(crate) const BBR_BW_FILTER_CYCLES: u32 = BBR_CYCLE_LEN + 2;
/// Minimum interval between min-RTT samples, in milliseconds.
pub(crate) const BBR_MIN_RTT_INTERVAL_MS: u64 = 10_000;
/// Minimum time spent in ProbeRTT, in milliseconds.
pub(crate) const BBR_MIN_PROBE_RTT_MODE_MS: u64 = 200;
/// Default pacing margin.
pub(crate) const BBR_PACING_MARGIN_PERCENT: f64 = 0.99;
/// Startup/high gain constant.
pub(crate) const BBR_HIGH_GAIN: f64 = 2.885_39;
/// Drain gain constant.
pub(crate) const BBR_DRAIN_GAIN: f64 = 1.0 / 2.885_39;
/// Congestion window gain constant.
pub(crate) const BBR_CWND_GAIN: f64 = 2.0;
/// Per-cycle pacing gain table.
pub(crate) const BBR_PACING_GAIN: [f64; 8] = [1.25, 0.75, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0];
/// Minimum BBR cwnd target.
pub(crate) const BBR_CWND_MIN_TARGET: u32 = 4;
/// Threshold for declaring full bandwidth.
pub(crate) const BBR_FULL_BW_THRESH: f64 = 1.25;
/// Consecutive rounds required for full bandwidth.
pub(crate) const BBR_FULL_BW_COUNT: u32 = 3;
/// Extra-acked gain.
pub(crate) const BBR_EXTRA_ACKED_GAIN: f64 = 1.0;
/// Window length for extra-acked accounting, in RTTs.
pub(crate) const BBR_EXTRA_ACKED_WIN_RTTS: u32 = 5;
/// Maximum extra-acked sample age, in milliseconds.
pub(crate) const BBR_EXTRA_ACKED_MAX_MS: u64 = 100;
