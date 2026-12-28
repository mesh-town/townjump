//! `StreamInner` constructor: the stream's initial state (shared by UdxStream::new and tests).
use super::*;

/// The automatic window of a stream built under the `rwa` token, with the gate settings from the environment.
pub(super) fn lab_rule(k: u32) -> recv_auto::Auto {
    let mut a = recv_auto::Auto::new(k);
    a.pressure = fix::rwp_on();
    a.set_gate_from_env();
    a
}

impl StreamInner {
    /// A fresh stream: not connected, window `DEFAULT_RWND`, rto `INITIAL_RTO_MS`.
    pub(super) fn new(
        read_tx: mpsc::UnboundedSender<StreamEvent>,
        close_tx: Option<oneshot::Sender<()>>,
    ) -> Self {
        let auto = fix::rwa_k().map(lab_rule);
        Self {
            remote_id: 0,
            remote_addr: None,
            connected: false,
            ended: false,
            next_seq: 0,
            pending_writes: Vec::new(),
            outgoing: SentMap::default(),
            end_seq: None,
            end_acked: false,
            next_remote_seq: 0,
            remote_acked: 0,
            recv_buf: BTreeMap::new(),
            recv_stamp: 0,
            remote_ended: false,
            recv_rwnd_max: if auto.is_some() {
                recv_window::MIN_RECV_WINDOW
            } else {
                DEFAULT_RWND
            },
            recv_rwnd_cap: DEFAULT_RWND,
            last_sent_window: std::cell::Cell::new(None),
            ack_hold: ack_hold::AckHold::default(),
            auto,
            budget: fix::env_budget().map(recv_share::RecvShare::new),
            unread: 0,
            recv_buf_bytes: 0,
            read_closed: false,
            destroy_sent: false,
            abort_requested: false,
            srtt: 0,
            rttvar: 0,
            rto: INITIAL_RTO_MS,
            rto_timeouts: 0,
            silence_limit: None,
            unanswered_since: None,
            rto_backoff: 0,
            rto_restart: false,
            last_rx: None,
            rto_fires: 0,
            zp: diag::Zp::default(),
            zr: diag::Zr::default(),
            send_rwnd: DEFAULT_RWND,
            write_high_watermark: WRITE_HIGH_WATERMARK,
            send_window_max: u32::MAX,
            zwp_active: false,
            mtu_state: MtuState::Base,
            mtu: MTU_BASE,
            mtu_probe_size: MTU_BASE + MTU_STEP,
            mtu_probe_count: 0,
            mtu_probe_wanted: false,
            mtu_max: MTU_MAX,
            udp: None,
            read_tx,
            read_stats: Default::default(),
            close_tx,
            notify_tx: None,
            congestion: crate::native::congestion::CongestionController::new(
                MAX_PAYLOAD as u32,
                INITIAL_RTO_MS,
            ),
            send_queue: SendQueue::default(),
            relay_target: None,
            firewall_hook: None,
            firewall_socket: None,
            writer_waker: None,
            change: None,
            extra_tables: Vec::new(),
            path_hook: None,
            direct_waiters: Vec::new(),
            closed: watch::channel(false).0,
        }
    }
}
