// Tests of the LAN responder lifecycle (registration, close, suspend, destroy).
// A child of lan_race_tests: shares its helpers.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the JS testnet: node and .tmp/npm-holesail"]
async fn lan_discovery_errors_do_not_fail_the_dht_path() {
    let _lan = LAN.lock().await;
    let net = support::start_testnet();
    // Port 0: sends fail. A held port: the responder cannot start. Neither may touch the DHT path.
    let held = UdpSocket::bind("0.0.0.0:0").expect("held");
    let busy = held.local_addr().expect("addr").port();
    let server = node(&net.factory, setup(busy)).await;
    let (srv, mut incoming) = server.create_server(ServerOpts::default()).expect("server");
    let key = key_pair(SEED);
    within(WAIT, "listen", srv.listen(key.clone()))
        .await
        .expect("listen");
    let client = node(&net.factory, setup(0)).await;
    let (conn, _) = tokio::join!(
        within(
            WAIT,
            "connect",
            client.connect(key.public_key, Default::default())
        ),
        accept_one(&mut incoming, "accept")
    );
    assert!(conn.is_ok(), "{:?}", conn.err());
    let _ = tokio::join!(client.destroy(), server.destroy());
}

/// Dials the address a LAN answer named with a second node: the handshake must be accepted.
async fn dial(port: u16, key: &KeyPair, addr: SocketAddrV4) {
    let client = node(&lan_closed_factory(), setup(port)).await;
    let node = &client.node;
    let dialed = node.handle.connect_to(
        &node.identity,
        key.public_key,
        std::net::SocketAddr::V4(addr),
        &node.runtime,
    );
    let result = within(WAIT, "dial", dialed).await;
    assert!(
        result.is_ok(),
        "the LAN answer led to a refusing port: {:?}",
        result.err()
    );
    let _ = client.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lan_answers_only_once_the_server_accepts_handshakes() {
    let _lan = LAN.lock().await;
    let port = group_port();
    // The gate holds the LAN registration after `listen` took the handshakes, until the test opens it.
    let gate = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut lan = setup(port);
    lan.gate = Some(gate.clone());
    let dht = node(&lan_closed_factory(), lan).await;
    let (server, mut incoming) = dht.create_server(ServerOpts::default()).expect("server");
    let key = key_pair(SEED);
    let listen = tokio::spawn({
        let key = key.clone();
        async move { (server.listen(key).await, server) }
    });
    assert_eq!(
        ask(port, &key).await,
        None,
        "answered before the registration"
    );
    gate.notify_one();
    let (listened, _server) = within(WAIT, "listen", listen).await.expect("join");
    listened.expect("listen");
    let local = dht.local_port().await.expect("port");
    let addr = within(WAIT, "ask", ask_some(port, &key))
        .await
        .expect("no answer after the gate opened");
    assert_eq!(addr.port(), local);
    tokio::join!(dial(port, &key, addr), accept_one(&mut incoming, "accept"));
    let _ = dht.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn close_stops_lan_answers() {
    let _lan = LAN.lock().await;
    let port = group_port();
    let (dht, server, _incoming, key) = serving(port, &empty_factory()).await;
    assert!(ask_some(port, &key).await.is_some());
    server.close().await.expect("close");
    assert_eq!(ask(port, &key).await, None);
    let _ = dht.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn suspended_node_does_not_answer_on_the_lan() {
    let _lan = LAN.lock().await;
    let port = group_port();
    let (dht, _server, _incoming, key) = serving(port, &empty_factory()).await;
    dht.suspend().await.expect("suspend");
    assert_eq!(ask(port, &key).await, None, "a suspended node answered");
    dht.resume().await.expect("resume");
    assert!(
        ask_some(port, &key).await.is_some(),
        "no answer after resume"
    );
    let _ = dht.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destroyed_node_stops_answering() {
    let _lan = LAN.lock().await;
    let port = group_port();
    let (dht, _server, _incoming, key) = serving(port, &empty_factory()).await;
    assert!(ask_some(port, &key).await.is_some());
    dht.destroy().await.expect("destroy");
    assert_eq!(ask(port, &key).await, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_walks_the_interfaces_again() {
    let _lan = LAN.lock().await;
    let mut real = townjump_lan::interfaces::ipv4_interfaces();
    real.sort();
    if real.is_empty() {
        return eprintln!("skipped: no non-loopback IPv4 interface on this host");
    }
    let list = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let shared = list.clone();
    let mut lan = setup(group_port());
    lan.interfaces = townjump_lan::InterfaceSource::new(move || shared.lock().unwrap().clone());
    let dht = node(&empty_factory(), lan).await;
    let target = peeroxide_dht::crypto::hash(&key_pair(SEED).public_key);
    dht.node.lan.register(target, 1);
    assert!(dht.node.lan.joined().is_empty());
    dht.suspend().await.expect("suspend");
    *list.lock().unwrap() = real.clone();
    dht.resume().await.expect("resume");
    assert_eq!(dht.node.lan.joined(), real);
    let _ = dht.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_responder_started_while_suspended_is_silent_until_resume() {
    let _lan = LAN.lock().await;
    let port = group_port();
    let dht = node(&empty_factory(), setup(port)).await;
    let key = key_pair(SEED);
    dht.suspend().await.expect("suspend");
    let target = peeroxide_dht::crypto::hash(&key.public_key);
    dht.node.lan.register(target, 1);
    assert_eq!(ask(port, &key).await, None, "answered while suspended");
    dht.resume().await.expect("resume");
    assert!(
        ask_some(port, &key).await.is_some(),
        "no answer after resume"
    );
    let _ = dht.destroy().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_registration_after_resume_is_not_paused() {
    let _lan = LAN.lock().await;
    let port = group_port();
    let dht = node(&empty_factory(), setup(port)).await;
    let key = key_pair(SEED);
    let key2 = key_pair(SEED + 1);
    // No responder exists yet: the resume must still clear the pause flag.
    dht.suspend().await.expect("suspend");
    dht.resume().await.expect("resume");
    dht.node
        .lan
        .register(peeroxide_dht::crypto::hash(&key.public_key), 1);
    assert_eq!(ask_some(port, &key).await.map(|a| a.port()), Some(1));
    dht.node
        .lan
        .register(peeroxide_dht::crypto::hash(&key2.public_key), 2);
    assert_eq!(ask_some(port, &key).await.map(|a| a.port()), Some(1));
    let _ = dht.destroy().await;
}
