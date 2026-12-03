//! Instrument `ZR`: line format, window time samples, silence without the `r` token; `ZP` peer-window counter.
use super::{RecvView, Zr};
use crate::native::stream::test_support::{stream_inner, with_queued, with_sent};
use std::time::{Duration, Instant};

fn view(adv: u32) -> RecvView {
    RecvView {
        rid: 7,
        max: 4_194_304,
        adv,
        unread: 100,
        ooo: 20,
        delivered: 5000,
        cap: 4_194_304,
        rtt_us: -1,
        epochs: 0,
        grows: 0,
        tkmax: 0,
        shrto: 0,
        pressure_grows: 0,
        pressure_denied: 0,
        nb: None,
        nh: 0,
    }
}

const KEYS: [&str; 16] = [
    "t",
    "lid",
    "rid",
    "max",
    "adv",
    "adv_min",
    "unread",
    "ooo",
    "ooo_max",
    "rx",
    "rxp",
    "rd",
    "rw_n",
    "rw_last_us",
    "rw_min_us",
    "first_ms",
];
const AUTO_KEYS: [&str; 8] = ["cap", "rtt_us", "ep", "grow", "tkmax", "shrto", "pg", "pgd"];

#[test]
fn zr_line_has_all_fields() {
    let mut zr = Zr::default();
    zr.set_lid(3);
    zr.note_data(1000, 90_000, 20, Instant::now());
    let line = zr.line(1500, &view(90_000));
    println!("{line}");
    assert!(line.starts_with("ZR t=1500 lid=3 rid=7 "), "{line}");
    let keys: Vec<&str> = line
        .split(' ')
        .skip(1)
        .map(|p| p.split_once('=').unwrap().0)
        .collect();
    let want: Vec<&str> = KEYS.iter().chain(&AUTO_KEYS).copied().collect();
    assert_eq!(keys, want, "{line}");
    assert!(line.contains(" rx=1000 rxp=1 rd=5000 "), "{line}");
}

#[test]
fn zr_window_time_sample_after_one_window() {
    let mut zr = Zr::default();
    let t0 = Instant::now();
    zr.note_data(30_000, 90_000, 0, t0);
    zr.note_data(30_000, 90_000, 0, t0 + Duration::from_millis(50));
    zr.note_data(30_000, 90_000, 0, t0 + Duration::from_millis(100));
    let line = zr.line(1000, &view(90_000));
    assert!(
        line.contains(" rw_n=1 rw_last_us=100000 rw_min_us=100000 "),
        "{line}"
    );
}

#[test]
fn zr_no_sample_before_window_received() {
    let mut zr = Zr::default();
    let t0 = Instant::now();
    zr.note_data(30_000, 90_000, 0, t0);
    zr.note_data(29_999, 90_000, 0, t0 + Duration::from_millis(100));
    let line = zr.line(1000, &view(90_000));
    assert!(
        line.contains(" rw_n=0 rw_last_us=0 rw_min_us=-1 "),
        "{line}"
    );
}

#[test]
fn zr_silent_without_token() {
    let mut inner = stream_inner();
    let now = Instant::now();
    inner.zr_data_at(false, 1000, now);
    inner.zr_state_at(false);
    assert!(inner.zr_tick_at(false, now).is_none());
    assert!(
        inner
            .zr_tick_at(false, now + Duration::from_secs(2))
            .is_none()
    );
    assert!(
        inner
            .zr_close_at(false, now + Duration::from_secs(3))
            .is_none()
    );
    assert!(inner.zr.line(0, &view(1)).contains(" rx=0 rxp=0 "));
}

#[test]
fn zr_prints_once_a_second_and_at_close() {
    let mut inner = stream_inner();
    let now = Instant::now();
    inner.zr_data_at(true, 1000, now);
    assert!(inner.zr_tick_at(true, now).is_none());
    assert!(
        inner
            .zr_tick_at(true, now + Duration::from_millis(900))
            .is_none()
    );
    let line = inner
        .zr_tick_at(true, now + Duration::from_millis(1100))
        .unwrap();
    assert!(line.contains(" rx=1000 rxp=1 "), "{line}");
    assert!(
        inner
            .zr_tick_at(true, now + Duration::from_millis(2200))
            .is_none()
    );
    assert!(
        inner
            .zr_close_at(true, now + Duration::from_secs(3))
            .is_some()
    );
    assert!(
        inner
            .zr_close_at(true, now + Duration::from_secs(4))
            .is_none()
    );
}

fn zp_view_line(inner: &mut crate::native::stream::StreamInner) -> String {
    let v = inner.zp_view();
    inner.zp.line(1, &v)
}

#[test]
fn zp_rwl_counts_only_peer_window_limit() {
    // cwnd below the peer window: the stop is `cwnd`, not the peer
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 3);
    with_queued(&mut inner, 3);
    inner.congestion.cwnd = 2;
    inner.send_rwnd = 100_000_000;
    inner.diag_step(0, 0, None);
    assert_eq!(inner.zp.rwl, 0);
    // peer window below cwnd: the peer stops the sending
    let mut inner = stream_inner();
    with_sent(&mut inner, 0, 3);
    with_queued(&mut inner, 3);
    inner.congestion.cwnd = 100;
    inner.send_rwnd = 1;
    inner.diag_step(0, 0, None);
    inner.diag_step(0, 0, None);
    assert_eq!(inner.zp.rwl, 2);
    let line = zp_view_line(&mut inner);
    println!("{line}");
    assert!(
        line.ends_with(" lid=0 rid=0 srtt_us=0 rwnd=1 rwl=2"),
        "{line}"
    );
}

#[test]
fn zr_line_has_auto_fields() {
    let mut zr = Zr::default();
    let mut v = view(90_000);
    v.rtt_us = 280_000;
    v.epochs = 5;
    v.grows = 3;
    let line = zr.line(1500, &v);
    println!("{line}");
    assert!(
        line.ends_with(" cap=4194304 rtt_us=280000 ep=5 grow=3 tkmax=0 shrto=0 pg=0 pgd=0"),
        "{line}"
    );
    for key in AUTO_KEYS {
        assert_eq!(line.matches(&format!(" {key}=")).count(), 1, "{line}");
    }
    // The next line counts only the epochs and growths after this one.
    v.epochs = 7;
    let line = zr.line(2500, &v);
    assert!(
        line.ends_with(" ep=2 grow=0 tkmax=0 shrto=0 pg=0 pgd=0"),
        "{line}"
    );
}

#[test]
fn recv_view_reports_auto_state() {
    // given: an automatic window with a 1 MB cap, a 280 ms estimate, 5 epochs, 3 growths, and a 128 KiB window
    let mut inner = stream_inner();
    inner.set_recv_window_max(1_000_000);
    inner.enable_auto(2);
    inner.recv_rwnd_max = 131_072;
    let auto = inner.auto.as_mut().expect("auto is on");
    auto.rtt = Some(Duration::from_millis(280));
    auto.epochs = 5;
    auto.grows = 3;
    // when / then: the view carries the cap apart from the window, and the auto counters
    let v = inner.recv_view();
    assert_eq!((v.cap, v.max), (1_000_000, 131_072));
    assert_eq!((v.rtt_us, v.epochs, v.grows), (280_000, 5, 3));
    // and: a stream without the automatic window reports no estimate and no epochs
    let plain = stream_inner().recv_view();
    assert_eq!((plain.rtt_us, plain.epochs, plain.grows), (-1, 0, 0));
    assert_eq!(plain.cap, crate::native::stream::DEFAULT_RWND);
}

#[test]
fn zr_line_has_shrink_fields() {
    let mut zr = Zr::default();
    let mut v = view(90_000);
    v.tkmax = 60_000;
    v.shrto = 120_000;
    let line = zr.line(1500, &v);
    assert!(
        line.ends_with(" tkmax=60000 shrto=120000 pg=0 pgd=0"),
        "{line}"
    );
    for key in ["tkmax", "shrto"] {
        assert_eq!(line.matches(&format!(" {key}=")).count(), 1, "{line}");
    }
}

#[test]
fn recv_view_reports_shrink_state() {
    let mut inner = stream_inner();
    inner.enable_auto(4);
    let t0 = Instant::now();
    let auto = inner.auto.as_mut().unwrap();
    auto.rtt = Some(Duration::from_millis(330));
    auto.epoch_start = Some(t0);
    inner.zr_data_at(true, 1000, t0);
    assert_eq!(inner.zr_tick_at(true, t0), None);
    let auto = inner.auto.as_mut().unwrap();
    auto.epoch_taken = 20_000;
    inner.auto_data(1000, t0 + Duration::from_millis(330));
    inner.auto.as_mut().unwrap().shrink_to = Some(80_000);
    let v = inner.recv_view();
    assert_eq!((v.tkmax, v.shrto), (20_000, 80_000));
    let line = inner
        .zr_tick_at(true, t0 + Duration::from_millis(1100))
        .expect("line");
    assert!(
        line.ends_with(" tkmax=20000 shrto=80000 pg=0 pgd=0"),
        "{line}"
    );
    let v = inner.recv_view();
    assert_eq!((v.tkmax, v.shrto), (0, 80_000));
}

#[test]
fn zr_line_has_nh_next_to_nb() {
    let mut zr = Zr::default();
    let mut v = view(90_000);
    v.nb = Some(5);
    v.nh = 3;
    let line = zr.line(1500, &v);
    assert!(line.contains(" nb=5 nh=3"), "{line}");
    v.nb = None;
    let line = zr.line(2500, &v);
    assert!(!line.contains("nb=") && !line.contains("nh="), "{line}");
}

#[test]
fn pgd_is_per_second() {
    let mut zr = Zr::default();
    let mut v = view(90_000);
    v.pressure_denied = 3;
    assert!(zr.line(1500, &v).ends_with(" pg=0 pgd=3"));
    v.pressure_denied = 5;
    assert!(zr.line(2500, &v).ends_with(" pg=0 pgd=2"));
}
