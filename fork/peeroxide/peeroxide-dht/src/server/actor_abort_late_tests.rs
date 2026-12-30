//! An abort that meets a connection, a late round or another call of the same client.

use super::*;
use crate::hyperdht::pair_via_relay;
use crate::secret_stream::SecretStreamError;
use crate::server::relay_flow_tests::relay as blind_relay;
use libudx::UdxStream;

type Client = Result<SecretStream<libudx::UdxAsyncStream>, SecretStreamError>;

/// The client side of the Noise session of `pending()`, over a connected stream.
async fn secure(stream: UdxStream) -> Client {
    let raw = stream.into_async_stream();
    SecretStream::from_session(true, raw, [0; 32], [0; 32], [0; 64], [2; 32]).await
}

/// Data goes to the server and back.
async fn assert_carries(
    client: &mut SecretStream<libudx::UdxAsyncStream>,
    server: &mut crate::hyperdht::PeerConnection,
) {
    client.write(b"ping").await.expect("client write");
    let got = server.stream.read().await.expect("server read");
    assert_eq!(got.expect("open"), b"ping");
    server.stream.write(b"pong").await.expect("server write");
    let got = client.read().await.expect("client read");
    assert_eq!(got.expect("open"), b"pong");
}

/// A state whose incoming connections the test takes.
async fn state_with_incoming(
    cl: &Cluster,
) -> (State, mpsc::Receiver<crate::hyperdht::PeerConnection>) {
    let server = node(cl, true).await;
    let (incoming, connections) = mpsc::channel(1);
    let rt = UdxRuntime::shared(server.rt.handle());
    let st = State::new(server.handle.clone(), rt, ServerOpts::default(), incoming);
    std::mem::forget(server);
    (st, connections)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_after_the_pair_stops_the_puzzle_and_keeps_the_stream() {
    within(async {
        let cl = cluster(4).await;
        let r = blind_relay(&cl).await;
        let (mut st, mut connections) = state_with_incoming(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (listener, caller) = client_listener().await;
        let id = open_slot(&mut st, &pool, &caller, b"relayed").await;
        start_round(&mut st, id, &caller).await.expect("an answer");
        assert_punching(&listener).await;

        let far = node(&cl, true).await;
        let far_rt = UdxRuntime::shared(far.rt.handle());
        let far_id = crate::hyperdht::alloc_stream_id();
        let near_id = st.table.get_mut(id).expect("slot").stream.local_id();
        let (server_key, client_key) = (KeyPair::generate(), KeyPair::generate());
        let keep = Duration::from_secs(5);
        let token = [5; 32];
        let (near, away) = tokio::join!(
            pair_via_relay(
                &st.dht,
                &server_key,
                &st.rt,
                r.pk,
                &[],
                token,
                false,
                near_id,
                keep
            ),
            pair_via_relay(
                &far.handle,
                &client_key,
                &far_rt,
                r.pk,
                &[],
                token,
                true,
                far_id,
                keep
            ),
        );
        let away = away.expect("client pair");
        let stream = far_rt.create_stream(far_id).await.expect("stream");
        stream
            .connect(&away.socket, away.remote_id, away.relay_addr)
            .await
            .expect("connect");
        let (internal, _notices) = mpsc::unbounded_channel();
        let notice = Internal::RelayPaired { id, paired: near };
        on_internal(&mut st, notice, &internal).await;
        let mut client = secure(stream).await.expect("client session");
        let mut server = connections.recv().await.expect("a connection");
        assert!(st.relayed.contains_key(&id));

        abort_round(&mut st, id).await.expect("an answer");

        assert!(!st.relayed.contains_key(&id));
        assert_quiet(&listener).await;
        assert_carries(&mut client, &mut server).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_before_the_punching_round_starts_no_punch() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (listener, client) = client_listener().await;
        let alone = open_slot(&mut st, &pool, &client, b"alone").await;
        let waits = open_slot(&mut st, &pool, &client, b"waits").await;
        let attempt = relay::attempt(Plan::Holepunch, None, Some(&named_relay()));
        st.table.get_mut(waits).expect("slot").relay = attempt;
        for id in [alone, waits] {
            abort_round(&mut st, id).await.expect("an answer");
            assert_eq!(start_round(&mut st, id, &client).await, None);
        }
        assert_quiet(&listener).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_after_the_client_arrived_changes_nothing() {
    within(async {
        let cl = cluster(3).await;
        let (mut st, mut connections) = state_with_incoming(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (_listener, caller) = client_listener().await;
        let id = open_slot(&mut st, &pool, &caller, b"arrived").await;
        let (internal, mut arrivals) = mpsc::unbounded_channel();
        let slot = st.table.get_mut(id).expect("slot");
        let server_id = slot.stream.local_id();
        let server_addr = slot.socket.local_addr().await.expect("address");
        slot.remote_udx_id = crate::hyperdht::alloc_stream_id();
        let far_id = slot.remote_udx_id;
        conn::arm_hook(&slot.stream, &slot.socket, far_id, id, &internal).expect("hook");
        let socket = st.rt.create_socket().await.expect("socket");
        socket
            .bind("127.0.0.1:0".parse().expect("address"))
            .await
            .expect("bind");
        let stream = st.rt.create_stream(far_id).await.expect("stream");
        stream
            .connect(&socket, server_id, server_addr)
            .await
            .expect("connect");
        let hello = tokio::spawn(secure(stream));
        let notice = arrivals.recv().await.expect("arrived");
        on_internal(&mut st, notice, &internal).await;
        let mut client = hello.await.expect("task").expect("client session");
        let mut server = connections.recv().await.expect("a connection");

        assert_eq!(abort_round(&mut st, id).await, None);

        assert_carries(&mut client, &mut server).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abort_of_one_call_keeps_the_other_call() {
    within(async {
        let cl = cluster(3).await;
        let mut st = idle_state(&cl).await;
        let pool = SocketPool::new("127.0.0.1".into());
        let (first_ear, first) = client_listener().await;
        let (second_ear, second) = client_listener().await;
        let one = open_slot(&mut st, &pool, &first, b"one").await;
        let two = open_slot(&mut st, &pool, &second, b"two").await;
        start_round(&mut st, one, &first).await.expect("an answer");
        start_round(&mut st, two, &second).await.expect("an answer");

        abort_round(&mut st, one).await.expect("an answer");

        assert_quiet(&first_ear).await;
        packets(&second_ear, Duration::from_millis(100)).await;
        assert_punching(&second_ear).await;
    })
    .await;
}
