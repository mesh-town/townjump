// Tests for the write limit of SecretStream (message.rs): a message that does not fit one frame
// fails before the cipher moves, so the stream stays usable.

use super::error::SecretStreamError;
use super::frame::MAX_MESSAGE_LEN;
use super::test_peer::stream_and_peer;
use crate::secretstream::ABYTES;

use tokio::time::Instant;

fn oversized() -> Vec<u8> {
    vec![0u8; MAX_MESSAGE_LEN - ABYTES + 1]
}

fn assert_too_large(err: SecretStreamError) {
    let SecretStreamError::MessageTooLarge { len } = err else {
        panic!("expected MessageTooLarge, got {err:?}");
    };
    assert_eq!(len, MAX_MESSAGE_LEN + 1);
}

#[tokio::test(start_paused = true)]
async fn oversized_write_fails_and_the_next_write_still_decrypts() {
    let (mut a, mut peer) = stream_and_peer(8192).await;
    let t0 = Instant::now();
    assert_too_large(a.write(&oversized()).await.unwrap_err());
    a.write(b"ok").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"ok");
}

#[tokio::test(start_paused = true)]
async fn oversized_write_on_a_half_fails_and_the_next_write_still_decrypts() {
    let (a, mut peer) = stream_and_peer(8192).await;
    let t0 = Instant::now();
    let (_rd, mut wr) = a.into_split();
    assert_too_large(wr.write(&oversized()).await.unwrap_err());
    wr.write(b"ok").await.unwrap();
    assert_eq!(peer.next_frame(t0).await.plain, b"ok");
}
