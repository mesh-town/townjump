//! Live tests, part 5: a route that is silent or slow does not hold up the connection
//! (`connect_hedge`). The fixture is in the parent (`reuse_live_tests.rs`), included from there.

use std::sync::Arc;

use super::*;
use crate::hyperdht::HolepunchFilter;

/// `true` when the peer closed the connection within 3 s.
async fn closed_soon(conn: &mut PeerConnection) -> bool {
    let read = tokio::time::timeout(Duration::from_secs(3), conn.stream.read()).await;
    matches!(read, Ok(Ok(None) | Err(_)))
}

mod dead_route {
    use super::*;

    #[tokio::test]
    async fn a_dead_route_costs_about_a_second() {
        within(async {
            // given: the client holds the first; the server closed its own, and its socket expired
            let mut fx = setup(Opts::default()).await;
            let Pair { client, server } = fx.when_connect().await;
            drop(server);
            tokio::time::sleep(LINGER + Duration::from_secs(1)).await;
            // when: a second connection
            let started = std::time::Instant::now();
            let second = fx.when_connect().await;
            let took = started.elapsed();
            // then: the dial started a second in, and data flows
            assert_eq!(fx.hits(), 1, "route was not tried");
            assert!(
                took > Duration::from_millis(900) && took < Duration::from_secs(3),
                "second connection took {took:?}"
            );
            assert!(echoes(second).await, "data did not arrive");
            // when: the socket of the second expires, and the dead route is tried once more
            tokio::time::sleep(LINGER + Duration::from_secs(1)).await;
            assert_eq!(fx.drops(), 0, "one failure dropped the route");
            let third = fx.when_connect().await;
            // then: the failure in the background was counted: the second one drops the route
            tokio::time::timeout(Duration::from_secs(10), async {
                while fx.drops() == 0 {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("the failure of the first retry was not counted");
            drop((third, client));
        })
        .await;
    }
}

mod slow_route {
    use super::*;

    #[tokio::test]
    async fn a_late_route_leaves_no_connection_at_the_server() {
        within(async {
            // given: a live first connection; the next retry over its route is late
            let mut fx = setup(Opts::default()).await;
            let first = fx.when_connect().await;
            let was = first.client.socket.clone();
            fx.client
                .handle
                .reuse
                .delay_next_route(Duration::from_millis(1500));
            // when: a second connection
            let second = fx.when_connect().await;
            assert!(
                !second.client.socket.ptr_eq(&was),
                "the dial did not win the race"
            );
            // then: the server also accepts the late route, and that connection closes by itself
            let mut late = accepted(&mut fx.server).await;
            assert!(closed_soon(&mut late).await, "the late connection is open");
            assert!(echoes(second).await, "data did not arrive");
            drop(first);
        })
        .await;
    }

    #[tokio::test]
    async fn a_late_route_that_wins_leaves_one_connection() {
        within(async {
            // given: a live first connection; the route is late, and the dial is later still: the
            // server has answered its handshake
            let mut fx = setup(Opts::default()).await;
            let first = fx.when_connect().await;
            let was = first.client.socket.clone();
            let reuse = fx.client.handle.reuse.clone();
            let dials = reuse.dials();
            reuse.delay_next_route(Duration::from_millis(1300));
            reuse.delay_next_dial(Duration::from_secs(2));
            // when: a second connection
            let second = fx.when_connect().await;
            // then: the dial ran and lost
            assert_eq!(reuse.dials(), dials + 1, "the dial did not start");
            assert!(reuse.take_dial_delay().is_none(), "the dial got no answer");
            assert!(second.client.socket.ptr_eq(&was), "the route did not win");
            // and: the lost dial brings no connection to the server
            let more =
                tokio::time::timeout(Duration::from_secs(4), fx.server.incoming.recv()).await;
            assert!(more.is_err(), "the lost dial left a connection");
            assert!(echoes(second).await, "data did not arrive");
            drop(first);
        })
        .await;
    }

    #[tokio::test]
    async fn a_route_in_the_background_frees_the_punch_filter() {
        within(async {
            // given: a live first connection; the next retry over its route is slow
            let mut fx = setup(Opts::default()).await;
            let first = fx.when_connect().await;
            fx.client
                .handle
                .reuse
                .delay_next_route(Duration::from_secs(5));
            let ticket = Arc::new(());
            let held = Arc::downgrade(&ticket);
            let opts = ConnectOpts {
                holepunch: Some(HolepunchFilter::new(move |_| {
                    Arc::strong_count(&ticket) > 0
                })),
                ..fx.connect_opts.clone()
            };
            // when: the dial wins the second connection
            let second = fx
                .client
                .handle
                .connect_with_options(
                    &fx.client_key,
                    fx.server_key.public_key,
                    &[],
                    &fx.client.rt,
                    opts,
                )
                .await
                .expect("connect");
            // then: nothing holds the filter, though the route still runs
            assert!(held.upgrade().is_none(), "the route holds the filter");
            drop((first, second));
        })
        .await;
    }
}

mod live_route {
    use super::*;

    #[tokio::test]
    async fn a_live_route_starts_no_dial() {
        within(async {
            // given: a live first connection
            let mut fx = setup(Opts::default()).await;
            let first = fx.when_connect().await;
            let dials = fx.client.handle.reuse.dials();
            // when: a second connection
            let second = fx.when_connect().await;
            // then: it is on the same socket, no dial started, the server accepted one connection
            assert!(second.client.socket.ptr_eq(&first.client.socket));
            assert_eq!(fx.client.handle.reuse.dials(), dials, "a dial started");
            let more =
                tokio::time::timeout(Duration::from_secs(2), fx.server.incoming.recv()).await;
            assert!(more.is_err(), "the server accepted one more connection");
            drop((first, second));
        })
        .await;
    }
}
