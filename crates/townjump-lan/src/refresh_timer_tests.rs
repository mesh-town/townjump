use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::interfaces::ipv4_interfaces;
use crate::responder::INTERFACE_REFRESH;
use crate::{InterfaceSource, LanConfig, Responder};

type Shared = Arc<Mutex<Vec<Ipv4Addr>>>;

/// A source whose list a test switches at will, and that counts its calls.
fn counting(initial: Vec<Ipv4Addr>) -> (InterfaceSource, Shared, Arc<AtomicUsize>) {
    let list: Shared = Arc::new(Mutex::new(initial));
    let calls = Arc::new(AtomicUsize::new(0));
    let (l, c) = (list.clone(), calls.clone());
    let source = InterfaceSource::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
        l.lock().unwrap().clone()
    });
    (source, list, calls)
}

fn cfg(port: u16) -> LanConfig {
    LanConfig {
        port,
        ..LanConfig::default()
    }
}

fn host_interfaces() -> Option<Vec<Ipv4Addr>> {
    let mut all = ipv4_interfaces();
    if all.is_empty() {
        eprintln!("skipped: no non-loopback IPv4 interface on this host");
        return None;
    }
    all.sort();
    Some(all)
}

/// Lets the spawned tasks run (the timer arms itself on its first poll).
async fn settle() {
    for _ in 0..5 {
        tokio::task::yield_now().await;
    }
}

/// Moves the clock and lets the timer task react.
async fn advance(d: Duration) {
    tokio::time::advance(d).await;
    settle().await;
}

#[tokio::test(start_paused = true)]
async fn a_new_interface_is_joined_within_the_refresh_period() {
    let Some(all) = host_interfaces() else { return };
    let (source, list, _calls) = counting(Vec::new());
    let r = Responder::start_with(&cfg(28711), source).unwrap();
    settle().await;
    *list.lock().unwrap() = all.clone();
    advance(INTERFACE_REFRESH - Duration::from_secs(1)).await;
    assert!(r.joined_interfaces().is_empty());
    advance(Duration::from_secs(2)).await;
    assert_eq!(r.joined_interfaces(), all);
}

#[cfg_attr(
    windows,
    ignore = "Windows rejects a second IP_ADD_MEMBERSHIP on a held group; see membership_tests"
)]
#[tokio::test(start_paused = true)]
async fn a_vanished_interface_is_forgotten_by_the_timer() {
    let Some(all) = host_interfaces() else { return };
    let (source, list, _calls) = counting(all.clone());
    let r = Responder::start_with(&cfg(28712), source).unwrap();
    settle().await;
    assert_eq!(r.joined_interfaces(), all);
    list.lock().unwrap().clear();
    advance(INTERFACE_REFRESH + Duration::from_secs(1)).await;
    assert!(r.joined_interfaces().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_paused_responder_does_not_walk_the_interfaces() {
    let Some(all) = host_interfaces() else { return };
    let (source, list, calls) = counting(Vec::new());
    let r = Responder::start_with(&cfg(28713), source).unwrap();
    settle().await;
    r.set_paused(true);
    let before = calls.load(Ordering::SeqCst);
    *list.lock().unwrap() = all;
    advance(INTERFACE_REFRESH * 3).await;
    assert!(r.joined_interfaces().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), before);
}

#[tokio::test(start_paused = true)]
async fn a_closed_responder_stops_the_timer() {
    let (source, _list, calls) = counting(Vec::new());
    let r = Responder::start_with(&cfg(28714), source).unwrap();
    settle().await;
    advance(INTERFACE_REFRESH + Duration::from_secs(1)).await;
    let walked = calls.load(Ordering::SeqCst);
    assert!(walked >= 2, "the timer must have walked once, got {walked}");
    r.close();
    advance(INTERFACE_REFRESH * 3).await;
    assert_eq!(calls.load(Ordering::SeqCst), walked);
}
