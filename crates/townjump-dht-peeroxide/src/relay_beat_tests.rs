// The beat of a relay node: `set_on_beat` and `beat` reach its DHT node, and clients still reach the relay.
use crate::RelayOpts;
use crate::native_testnet_tests::{
    DEFAULT_SIZE, assert_echo, echo_first, native_testnet, relay_only,
};
use townjump_dht::{ConnectOpts, ServerOpts};
use townjump_testkit::key_pair;

const RELAY: u8 = 0xe1;
const SERVER: u8 = 0xe2;
const CLIENT: u8 = 0xe3;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mode_and_the_beat_reach_the_dht_node_of_the_relay() {
    let net = native_testnet(DEFAULT_SIZE).await;
    let relay = net.relay_with(RelayOpts::default()).await;
    let beats = || (relay.beats(), relay.node.handle.dht().beats());
    assert_eq!(beats(), (None, None), "a relay starts with own timers");
    relay.beat();
    assert_eq!(beats(), (None, None), "a beat with own timers does nothing");
    relay.set_on_beat(true);
    relay.beat();
    relay.beat();
    assert_eq!(beats(), (Some(2), Some(2)));
    relay.set_on_beat(false);
    assert_eq!(beats(), (None, None));
}

/// No beat comes at all here: a request of a client does not wait for one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[cfg_attr(
    windows,
    ignore = "a relayed pairing of loopback testnet nodes aborts on Windows (RELAY_ABORTED); a 127.0.0.1 socket cannot send to a LAN address there"
)]
async fn a_relay_on_the_beat_pairs_its_clients_at_once() {
    let net = native_testnet(DEFAULT_SIZE).await;
    let opts = RelayOpts {
        identity: Some(key_pair(RELAY)),
        ..Default::default()
    };
    let relay = net.relay_with(opts).await;
    relay.set_on_beat(true);
    net.wait_announced(&relay.public_key()).await;
    let (_node, _server, incoming) = net.listening(SERVER, ServerOpts::default()).await;
    echo_first(incoming);
    let mut opts = ConnectOpts {
        relay_through: Some(relay.public_key().into()),
        ..Default::default()
    };
    relay_only(&mut opts);
    let server = key_pair(SERVER).public_key;
    let (_client, conn) = net.connect_from(CLIENT, server, opts).await;
    assert_echo(conn.expect("the relay pairs the client")).await;
}
