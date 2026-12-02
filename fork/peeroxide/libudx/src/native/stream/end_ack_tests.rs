//! The processor outlives `Shutdown` while our END waits for its ACK (C closes a stream only when both ends are done).
use super::test_support::*;
use super::*;

/// One datagram of the raw peer; polls without a timer, so a paused clock does not run ahead of the socket.
async fn poll_raw(raw: &tokio::net::UdpSocket) -> Vec<u8> {
    let mut buf = vec![0u8; 2048];
    for _ in 0..5000 {
        if let Ok((n, _)) = raw.try_recv_from(&mut buf) {
            return buf[..n].to_vec();
        }
        tokio::task::yield_now().await;
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("END on the wire");
}

/// Starts `shutdown()` (queues END), reads the END on the raw peer and tells the processor to shut down.
/// Returns the stream, the END number and the peer socket.
async fn end_in_flight() -> (Arc<UdxStream>, u32, Rig) {
    let mut rig = connected_pair_two_sockets().await;
    let stream = Arc::new(std::mem::replace(
        &mut rig.stream,
        rig.runtime.create_stream(2).await.unwrap(),
    ));
    let s = stream.clone();
    tokio::spawn(async move {
        let _ = s.shutdown().await;
    });
    let packet = poll_raw(&rig.r1).await;
    let hdr = Header::decode(&packet).unwrap();
    assert!(hdr.has_flag(FLAG_END));
    let tx = stream.inner.lock().unwrap().notify_tx.clone().unwrap();
    tx.send(StreamNotify::Shutdown).unwrap();
    (stream, hdr.seq, rig)
}

fn processor_finished(stream: &UdxStream) -> bool {
    stream
        .processor
        .lock()
        .unwrap()
        .as_ref()
        .is_none_or(|h| h.is_finished())
}

#[tokio::test]
async fn shutdown_waits_for_end_ack_then_exits() {
    // given: END in flight, Shutdown delivered
    let (stream, seq, rig) = end_in_flight().await;
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
    // then: the processor still runs, the END is not acked
    assert!(!processor_finished(&stream), "exited before the END ACK");
    assert!(!stream.inner.lock().unwrap().end_acked);
    // when: the peer acks the END
    let ack = peer_packet(0, 0, seq.wrapping_add(1), b"");
    rig.r1.send_to(&ack, rig.addr1).await.unwrap();
    for _ in 0..200 {
        if processor_finished(&stream) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // then: it exits with the END acked
    assert!(processor_finished(&stream), "no exit after the END ACK");
    // the tombstone kind ("Ended" or "Destroyed") is `end_acked` of the stream at burial
    assert!(
        stream.inner.lock().unwrap().end_acked,
        "tombstone would be Destroyed"
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_without_end_ack_exits_by_rto_failure() {
    // given: END in flight, Shutdown delivered, the peer never answers
    let (stream, _seq, _rig) = end_in_flight().await;
    // when: the clock runs; the limit is MAX_RTO_TIMEOUTS = 6 (the 7th firing fails), each at most MAX_RTO_MS = 30 s
    let mut waited = 0u32;
    while !processor_finished(&stream) && waited < 400 {
        tokio::time::advance(Duration::from_secs(1)).await;
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        waited += 1;
    }
    // then: it exits within 7 * 30 s of virtual time, the END stays unacked
    assert!(
        processor_finished(&stream),
        "still running after {waited} s"
    );
    assert!(waited <= 7 * 30, "{waited} s");
    assert!(!stream.inner.lock().unwrap().end_acked);
}
