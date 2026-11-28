// JS: libudx/src/udx.c:1197-1200 (RTO exhausted: close_stream(ETIMEDOUT), nothing is sent)
//! Close parity after an RTO failure: no DESTROY goes out, but the tombstone answers a late DATA of the peer.
#![deny(clippy::all)]

mod common;

use std::time::Duration;

use common::raw_peer::{FLAG_DESTROY, Link, data_packet, flags_of};
use common::with_timeout;
use libudx::UdxError;

#[tokio::test]
async fn rto_failure_sends_no_destroy_but_tombstone_answers_late_data() {
    with_timeout(Duration::from_secs(30), async {
        // given: the peer is silent; the task writes and hands the stream back (a dropped raw stream leaves no tombstone)
        let Link {
            mut peer,
            stream,
            keep_alive: _keep,
        } = Link::new().await;
        peer.restart_clock();
        let write = tokio::spawn(async move {
            let result = stream.write(b"hello").await;
            (result, stream)
        });
        // when: the RTO schedule runs out
        let packets = peer.collect_for(Duration::from_millis(13_500)).await;
        let (result, _stream) = write.await.expect("write task");
        let Err(UdxError::Io(error)) = result else {
            panic!("write must fail with Io(TimedOut), not {result:?}");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
        // then 1: no DESTROY among the packets (reference parity)
        assert!(
            packets
                .iter()
                .all(|(_, packet)| flags_of(packet) & FLAG_DESTROY == 0),
            "DESTROY was sent on the RTO failure"
        );
        // when: a late DATA of the peer arrives
        peer.send(&data_packet(0, b"late")).await;
        // then 2: the tombstone answers with DESTROY
        let (_, reply) = peer
            .recv_within(Duration::from_secs(1))
            .await
            .expect("no DESTROY for the late DATA");
        assert_ne!(flags_of(&reply) & FLAG_DESTROY, 0);
    })
    .await;
}
