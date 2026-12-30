# Wire deltas, part 2: hyperdht, encodings, relay (D11-D19)

Continues [deltas.md](deltas.md): the audience, reference versions, terms and summary table are there. These sections go
beyond the version changes proper.

## D11. hyperdht: LAN pre-holepunch and the handshake reply (beyond the list)

- **Handshake reply from the puncher socket** (`69bfcf0`, hyperdht 6.33.0, `lib/server.js:_addHandshake`, the `_reply`
  path: `replyFromPuncher`).
  - Was: the server created a puncher and replied from the server socket.
  - Now: if the client is on the **same network** (the same external address
    `clientAddress.host === serverAddress.host`, a direct connection not through a relay) and the client has private
    addresses (`isPrivate`), the puncher is created for the LAN pre-holepunch, but `replyFromPuncher` stays `false`, and
    in the handshake the server still announces the **ordinary** server socket; in other cases `replyFromPuncher = true`
    and the puncher socket is announced
    (`return { socket: h.replyFromPuncher ? h.puncher.socket : null, noise: h.reply }`).
  - On the wire, what changes is the source UDP port of the handshake reply; the `holepunch` part is the same.
- **LAN-shortcut race with the holepunch** (`400f2cb`, `lib/connect.js`): was — `await c.dht.ping(LAN address)`; a
  failed ping aborted the connection (`HOLEPUNCH_ABORTED`).
  - Now — the ping runs in parallel with the ordinary holepunch; a successful ping calls `onsocket` (whoever arrives
    first takes `rawStream`), a failure does not interrupt; if the remote node cannot be holepunched, the LAN is the
    only path.
  - On the wire: parallel probes to private addresses at the same time as the holepunch instead of a strictly preceding
    ping.
- **Relay keepalive and the tail** (`120364a`): `relayKeepAlive: 5000`, the server keeps the relay socket alive; the
  relay connection's keepalive is an ordinary HYPERDHT channel, no separate bytes were introduced.
- Other changes in 6.30 → 6.34 (`7869f2f`, `ac4b1da`, `4b91712`, `ac6eaa5`, `2e7d760`, `1c5080a`: handshake cleanup,
  statistics, invalid ports in the firewall) — local behavior, they do not change the wire.

**Rust:** `hyperdht/connect_finish.rs` has `is_addr_private`,
`should_direct_connect(relayed, firewall, remote_holepunchable)`, and `holepuncher.rs` has `match_address`.

The socket of the handshake reply is decided by `handle_server_handshake` (`hyperdht/server_run.rs`; the new server —
`server/handshake.rs`) and `handle_peer_handshake` (`hyperdht/node_handshake.rs`); what JS does is shown in the two
blocks below.

**JS facts about which socket the server replies from to a handshake** (probe
`testvectors/probes-js/fork-d11-probe-js.mjs`, output `fork-d11-probe-js.out.txt`, hyperdht 6.34.0, a testnet of 8 nodes
on 127.0.0.1; "fw" is a node with `firewalled = true`, forced by `_checkIfFirewalled = async () => true`; the client is
fw too, otherwise it is open and no puncher is created).

Server sockets: `server` (port `local_port()`), `client` (outgoing, on which an fw node receives FROM_RELAY), `pool`
(the puncher socket).
- open: direct — received on `server`, the reply from `server` to the client; relay — from `server` to `req.from`
  (holder H1); second (FROM_SECOND_RELAY: client → H1 with `relayAddress`=R2, H1 → R2, R2 → server) — from `server` to
  `relayAddress` (H1), not to `req.from` (R2).
- fw without LAN: direct — received on `server` (not on `client`!), the reply from `server`; relay — received on
  `client`, the reply from **`pool`** to `req.from`; second — received on `client`, the reply from `pool` to
  `relayAddress`.
- fw with a LAN shortcut (the client on the same host with a private address, `shareLocalAddress`): direct — as above;
  relay/second — received on `client`, the reply **from `client`** (the puncher is created, but
  `replyFromPuncher = false`).

The client sees in the reply `serverAddress` = the FROM_SERVER source address as seen by the holder (fw without LAN —
the puncher port; open — the `server` port): that is the NAT mapping for the holepunch.

**The mechanism in JS and where Rust differs.** `hyperdht/lib/server.js:_onpeerhandshake` returns
`{ socket: h.replyFromPuncher ? h.puncher.socket : null, noise }`; `null` means "the receiving socket"
(`dht-rpc/lib/io.js`: `opts.socket || this.socket`).

`replyFromPuncher = true` only in the last branch of `_addHandshake` (the request is not direct, the client is not open,
the server has no `remoteAddress()`, no LAN shortcut); for direct and an open client
`hs.onsocket(direct ? socket : dht.socket, …)`. `router.js:onpeerhandshake`: FROM_SECOND_RELAY without `relayAddress` —
silence, otherwise `req.relay(…, relayAddress)`.

The fork reproduces this (`handshake_route.rs`, `Io::relay(.., via)`, `relay_target`); the only difference is on the LAN
side. A client behind the server's own public address (`server/plan.rs::same_host`, kept for the log only) gets
`Plan::Holepunch` like any firewalled client: the puncher is created and the server replies from the puncher socket.

The client side, when `same_host` and `local_connection` hold, checks the private addresses from the server's
advertisement on the holepunch branch, in parallel with the ordinary holepunch rounds: one address at a time, up to 2 s
each, with a 1-byte punch probe (reflected by the server's passive puncher) plus a DHT ping to the node socket; the
first reply counts.

The first success wins and the other path is cancelled; if both fail, the connection ends with `HolepunchFailed` instead
of a connection on a dead stream. The candidate order is: the address on one of our own subnets (by mask), then
`Holepuncher.matchAddress` over our non-loopback interface addresses (JS `connect.js:252-256`), then the other LAN
addresses in advertised order.

Rust takes only the JS `isPrivate` addresses (10/8, 100.64/10, 127/8, 169.254/16, 172.16/12, 192.168/16) and drops its
own; JS takes every non-reserved address (`onlyNonReserved`, `connect.js:252`), public ones included. So reserved ranges
(192.0.2/24, 198.18/15, 224/4 and the like) are never candidates.

For the direct address when `same_host` holds, the fallback order is: own subnet, `matchAddress`, the first LAN address,
the first public one, the server address; "public" means not a JS `bogon` address (`getFirstRemoteAddress`).

Differences that remain: the subnet mask comes first (more exact than `matchAddress`), all candidates are probed in turn
(JS probes one), and the fallback takes the first LAN address, then the first public one (JS takes the first
non-reserved one). The client announces its local addresses only with `local_connection` (JS `c.lan`).

A firewalled JS client does not announce its reflexive address (`dht-rpc` `remoteAddress()` is null), so it fails (b)
and keeps the holepunch path; a non-firewalled JS client announces `FIREWALL_OPEN` and gets `DialClient` before the
gate.

A Rust server is never `OPEN` on the public DHT (a Rust node never clears `firewalled`: it sends no outgoing
`PING_NAT`), so a client from another public IP always gets the holepunch plan.

**Server announce in JS** (`hyperdht/lib/announcer.js`, 6.34.0).

After a successful ANNOUNCE (`_commit`, :264-265) `{ relayAddress: msg.from, peerAddress: msg.to }` goes into `relays`
(`msg.from` is the relay node, `msg.to` is our address as the relay sees it), and `msg.from` goes into `relayAddresses`
(at most 3); with `!dht.firewalled` our own `remoteAddress()` comes first (:174-177).

The background (:111-125): a loop of up to 100 steps with a 3 s pause (~5 min), pinging relays; fewer than
`min(relays, MIN_ACTIVE = 3)` active — `refresh()`; then a new announce. `stop()` withdraws the announce from all known
relays.

The client picks the server's relay by matching `relayAddress` (`pickServerRelay`, `connect.js:~850`, otherwise
`relays[0]`) and sends PEER_HOLEPUNCH with `peerAddress = serverRelay.peerAddress` to `serverRelay.relayAddress`
(`updateHolepunch`, `connect.js:~550`) — so `peer_address` in the server's reply must be `msg.to`, not the client's
address.

## D12. compact-encoding 2.19.2 → 3.5.2 (beyond the list)

These change receive or encoding: `b302a4c` (3.0.0), `5636fb6` (3.2.0), `2af5451` (3.3.0), `d64fab1` (3.3.1), `c5f2047`
(3.5.2). The rest are new codecs, fast paths, types; the bytes are the same (fuzz of 20000 strings and 10000
floating-point numbers: no differences in encoding).

| What | Was → now | Visible on the wire |
|---|---|---|
| `c.buffer`/`c.binary` from `null` (`compact-encoding/index.js:buffer`) | writes byte `00` → throws `TypeError` | encoding: no (the holesail path does not pass `null` to `c.buffer`) |
| `c.buffer` of length 0 on receive | `null` → empty `Buffer` | yes: `hyperdht/lib/router.js:onpeerhandshake` is called for an empty `noise` (before, `null` — not called) |
| `c.raw.buffer` empty | `00` (1 byte) → empty (0 bytes) | yes, but not found on the holesail path |
| `c.uint` / `int` / `uint56` / `uint64` beyond ±2⁵³ | receive and write without a check → throws (`uint must be between 0 and 9007199254740991`; for `int` — ±2⁵² ) | receive: the `0xff` prefix with a value ≥ 2⁵³ is now rejected |
| `c.frame`, `c.arraybuffer`: length past the end | read past the end → `Out of bounds` | receive: yes |

`c.uint`: 0 → `00`, `0xfc` → `fc`, `0xfd` → `fdfd00`, `0xffff` → `fdffff`, `0x10000` → `fe00000100`, `0xffffffff` →
`feffffffff`, 2³² → `ff0000000001000000`, 2⁵³−1 → `ffffffffffffff1f00` — the bytes are identical in both versions; 2⁵³
(`ff0000000000002000`) — the old one writes it, the new one throws; decoding `ff0000000000002000` — the old one gives
9007199254740992, the new one throws.

**Upstream peeroxide 1.7.3** (`peeroxide-dht/src/compact_encoding.rs`): `decode_buffer` for length 0 returns `None` (2.x
behavior, `if len == 0 { return Ok(None) }`); `decode_uint`/`decode_uint64` have no limit check; `encode_buffer(None)`
writes `00`.

**In the fork.** `decode_uint` (the `0xff` branch) and `decode_uint56` throw `UintOutOfRange` for a value > 2^53−1 (as
in JS 3.x); `decode_buffer` of length 0 → `Some(vec![])` (JS 3.x), while `decode_optional_buffer` (`None` on empty) is
for the protomux channel id (JS `c.optionalBuffer`); a buffer with a gigantic length is an error, not a panic.

Unchanged: `decode_uint64` (it is `biguint64`, no limit), `c.frame` and `c.arraybuffer` are absent in Rust. Tests —
`compact_encoding/strict_tests.rs`.

**Vectors.** The `c.uint` table above; `buffer` (`00` → empty `Buffer`), `uint64 ff0000000000002000` → error, `frame`
length past the end → error.

**What of this the holesail path uses** (searched in the reference's `node_modules`). `c.buffer`: `dht-rpc/lib/io.js`
(only under `if (value)`), `hyperdht/lib/messages.js` (`noise`, `payload`, record `value`s; `pluginRequest.value` —
under `if (m.value)`).

`null` does not reach `c.buffer` on this path: `router.js:98` `if (!reply || !reply.noise) return` comes before
encoding, in the relay branches the fields are taken from the decoded message, `payload` is the result of
`payload.encrypt(...)`.

Relay `noise`/`payload` of length 0: the old version decodes `null` and writes `00`, the new one — an empty `Buffer` and
also `00`; the bytes are the same.

The rest: `protomux` — `c.optionalBuffer` for the id; `blind-relay` — `c.fixed32` for the token (`null` and a wrong
length throw in both); `dht-rpc/lib/peer.js` — `c.ipv4Address`; `hyperdht/lib/messages.js:316` `c.array(c.raw)` did not
change; `@hyperswarm/secret-stream` does not use compact-encoding.

**Unchanged:** `string` (lone surrogates → `efbfbd`), `fixed32/64`, `bool`, `array`, `biguint`, `float`, `ipv4/ipv6`;
the full input table is 173 rows (old) / 174 (reference, +`uint32be`), the differences are only above and in the error
text.

Fuzz of receiving random buffers (140000 cases): "the old one returned a number, the reference threw" — `uint` 89 of
5000, `uint64` 1582, `uint56` 1768; no reverse cases.

## D13. protomux 3.10.1 → 3.12.1: length in a batch (beyond the list)

`bdc3b78` (3.12.1, `protomux/index.js:_onbatch`): was `state.end = state.start + len`; now
`state.end = Math.min(state.start + len, end)`. A batch is the frame `00 00 <channel id> <len> <type> <body>`. For
correct batches the bytes and parsing are the same (checked with 9 frames: two in a row `0000010300015203000152`, an
empty frame, a plain frame — identical).

If `len` is larger than the rest of the frame: the old version accepts the message and reads past the end, the channel's
reply goes out as a **batch** `00000103000152`; the new one replies with a **plain** frame `01000152`, and a string
longer than the data gives `Out of bounds` and the mux closes.

The rest (`9cf17f2` id → `c.optionalBuffer`, `6044bba`, `e0fa729`) is not visible on the wire: the open frame
`000101017000` matches.

**Rust:** `peeroxide-dht/src/protomux.rs` parsing of `CTRL_BATCH` requires `state.start + len <= end` and otherwise
returns `InvalidFrame("batch item overflows frame")` — that is, it matches the stricter new behavior; the response to a
malformed frame in the JS reference is a plain frame or a mux close, in Rust a frame error. No separate change is needed
for valid batches.

**Vectors.** The batch frames above (`0000 01 14 00 03616263` etc.) → the reply bytes.

## D14. blind-relay 1.4.0 → 1.6.1 (beyond the list)

`0bfb303` (`blind-relay/index.js:_onunpair`). Was: an `unpair` by the token of an already paired pair closed
(`destroy(PAIRING_CANCELLED)`) only the stream of the sender. Now: `link.destroyPair(err)` — **both** streams of the
pair are torn down; closing the session also tears down the links.

The format of `pair` messages (`flags` bitfield, `fixed32` token, `uint` id, `uint` seq) and `unpair` did not change,
there are no timeouts. Visible on the relay server (the pair's second UDX stream is closed). The client did not change.

**Rust:** `peeroxide-dht/src/blind_relay.rs:BlindRelayServer::unpair` (returns `UnpairOutcome`) must close both streams
for an active pair. The client (`BlindRelayClient::unpair`) needs no changes.

## D15. Packages with no wire changes

- `dht-rpc` 6.26.4 → 6.27.0: `ipv4Address` from `compact-encoding` instead of `compact-encoding-net`; the node id and
  address encoding are the same (`id('1.2.3.4',80)` = `7ec2783f74eca4b81ee86871fcce7f911efdbf58279696d7c92638ee097af502`
  in both; `ipv4Array` `020102030450000808080849c2` in both).
- `hypercore-crypto` 3.6.1 → 3.7.0: `namespace('hyperswarm/dht', [0..12])`, `hash`, `data`, `discoveryKey`, signatures —
  outputs are equal (`hash('abc') = bddd813c634239723171ef3fee98579b94964e3bb1cb3e427262c8c068d52319`).
  - The first 8 bytes of `NS` for id 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 11, 12: `14d6d4b49214ab10`, `f1191cd5e67b10b5`,
    `0ea5f9f225bac23c`, `c9e2bffb41e679fc`, `36386adddf9f6fd6`, `ded293cd93fb395e`, `668e823edd5ce7f5`,
    `cda4d97105a38a41`, `1ce0cc184aa7d815`, `ff40419103cc0214`, `d3c98c1e7a84e405`, `4d7cd7a2bcad2c60`.
- `@hyperswarm/secret-stream` 6.9.1 → 6.9.2: only the `filterZeroByteMessages` flag (D5).

## D16. hyperdht: final holepunch reply

The client ends the final holepunch round at once in three cases, as the reference does (`connect.js:580-581`,
`:749-754`):
- Any reply code other than NONE (also `TRY_LATER`) gives `HolepunchAborted` (reference: `REMOTE_ABORTED`).
  - `TRY_LATER` is not retried; with a relay, the connection stays on the relay.
  - This is a difference: the reference, when it has a relay token, pauses 10-20 s and repeats the round through the
    server relay (`connect.js:743-746`, `:758-761`).
- A reply with `punching=false` gives `HolepunchFailed` (reference: `REMOTE_NOT_HOLEPUNCHING`).
- `punch()` = false gives `HolepunchFailed` (reference: `REMOTE_NOT_HOLEPUNCHABLE`). A `Connected` event already in the
  queue wins.
- Not changed: the same codes in the probe rounds (no server sends them) and a final reply that fails to decrypt
  (reference: `HOLEPUNCH_INVALID`; only a corrupted reply).

## D17. hyperdht: the passive side replaces the old punches of a client

The reference runs one random punch at a time and waits after each one (`server.js:587-611`). This node differs:
- A punch takes a place when the own NAT or the NAT of the client is random. A node with a random NAT runs up to three
  such punches at a time.
- A new call of a client stops all its old punches when the own NAT is random, or when a relay can reach the client and
  no direct path to it is proven. In all other cases the dials of a client run side by side.
- A relay can reach the client when its last relay pair worked. A failed pair means that it cannot. The node remembers
  this for 10 min. With no such memory, the handshake names a relay or it does not. To refuse the punch of a
  handshake that names no relay, the node trusts a pair that worked for 1 min only: the relay can be dead by then.
- A direct path to the client is a proof for 10 min. A punch that runs out of time removes an older proof.
- A node that saves its battery (`set_on_beat`) starts no punch with a random NAT when a relay can reach the client:
  the client gets `TRY_LATER`.

## D18. hyperdht: a route after the switch from the relay needs an answer of the peer

The reference keeps the socket and adds the route as soon as the stream moves to the direct path (`connect.js`,
`onsocket`). This node holds the socket then, but adds the route only after the peer answers a ping on it. A peer that
does not read its socket after the switch stays silent, and a route to it would delay each new connection (D19). It
asks again 3 s after the first answer and drops the route when the peer went silent. A
client also takes a route reply that names a relay: the server dials it on the route socket.

## D19. hyperdht: a silent route does not hold up the connect

The reference waits for the end of the retry over a route before it starts FIND_PEER (`connect.js:171-190`). A route
that leads nowhere, for example after a NAT dropped its entry, costs about 4 s: one request and three repeats. This node
starts the usual connect when the route gives no answer in 1 s, and the first success wins. A route that fails sooner
starts the usual connect at once; a route that answers in time starts nothing else. The wire format does not change.

- A route that lost runs to its end. If it fails, the failure counts for the route. If the peer answers late, the node
  closes that connection, so the peer sees one more connection that ends at once.
- A failure does not count when the route got a new address after the retry began.

## D20. hyperdht: the caller reports an abort also when the dial is dropped

The reference sends `PEER_HOLEPUNCH` with `error: ABORTED` when its code calls `abort()` on a connect. Here a caller
gives up when it drops the dial, and no code of the dial runs after that. This node sends the same message from the drop.
Without it the peer punches until its own window ends.

- The message goes out when the punching round was sent and the punch ends without a connection: the time runs out,
  the punch cannot start, the punch is aborted, the request fails, or the dial is dropped.
- It does not go out after a connection, after an error in the reply of the peer, or after a reply that says the peer
  does not punch.
- It does not go out when the dial also probes the local network: both paths use one handshake of the peer, and the
  abort would end it.
- It goes over the node socket with the same relay, target and holepunch id. The node repeats the request when no
  reply comes. The content of the reply is not used.
