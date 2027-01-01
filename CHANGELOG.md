# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project uses [Semantic Versioning](https://semver.org/).

## Unreleased

- `PeeroxideDht::outside_ip` gives the IPv4 address other nodes see this node at. Behind a NAT, it is the outside address
  of the router.
- A client that gives up on a hole punch now tells the peer, also when the application drops the dial. The peer stops
  its punch at once. Before, it sent packets until its own window ended.
- A connection that moves from a relay to the direct path now keeps its socket and remembers the route when the peer
  answers on it. The next connections to this peer go direct at once. Both sides need reusable sockets.
- Fix: a connection over a remembered route works with a server that names a relay.
- Fix: a server keeps the node socket out of the held sockets when a client reaches it before the relay does.
- Server: a new call of a client that a relay can reach stops the old hole punches of that client. Before, the node
  also answered the dials that the client dropped. A node with a random NAT replaces the old punch of every client. A
  proven direct path lets parallel dials run side by side. A node on the beat starts no punch with a random NAT when a
  relay can reach the client. A client that dials now tells its `holepunch` filter the NAT kind of its own node, not
  "unknown".
- Fix: a connection through a relay now moves to the direct path when the server is behind a random NAT. The client comes
  to one of the many sockets of the punch, and the server watched only the first one. The server stayed on the relay,
  the client did not, and the connection broke after about 16 s.
- Fix: a relay pair that comes after the punching round no longer shortens the punch of the server. The server probed for
  10 s after the pair, and the client for 30 s. Now the server probes for the full 35 s.
- Fix: a client that reached the server directly while the relay still paired them keeps its connection. Before, the
  server dropped that connection when the pair came.
- A beat for a device that saves its battery: with `PeeroxideDht::set_on_beat(true)` the node sends its maintenance
  packets only when the application calls `PeeroxideDht::beat`. These are the keepalives of the tunnels, the pings of the
  relays that hold the server record, and the pings and the refresh of the routing table. `PeeroxideDht::set_quiet`
  is for the other side: a peer that keeps the tunnels alive on its beat gets a keepalive only after 25 s without a packet.
  In peeroxide-dht: `DhtHandle::set_on_beat`, `DhtHandle::beat`, `SecretStream::keep_alive_within`,
  `SecretStream::set_quiet_keep_alive`. Without these calls nothing changes.
- Blind relay: `PeeroxideRelay::set_on_beat` and `PeeroxideRelay::beat` do the same for the node of a relay: its pings
  and the refresh of its routing table wait for the beat. The packets of its clients do not wait.
- libudx: in a flow of data, one ACK confirms two packets, so a downloading device sends about half as many packets.
  The ACK of a single packet waits at most 10 ms. A repeated packet, an out-of-order packet, the end of the stream
  and the first 32 packets after a pause get the ACK at once, as before. The packet format is the same. Before, each data packet got its own
  ACK, as in the JavaScript reference.
- A silence limit for a peer that sleeps: `PeeroxideDht::set_silence_limit` keeps the tunnels to that peer open for
  the given time without an answer, and `PeeroxideDht::silence_limit` reads it. The pause between repeats doubles, and
  a packet from the peer brings the next repeat forward. In libudx: `UdxAsyncStream::set_silence_limit`. Without a
  limit nothing changes: the stream fails after six repeats.
- Blind relay: `RelayOpts::silence_limit` sets how long the relay waits for a client that sleeps before it ends the
  pairs of that client. Without a limit nothing changes: the control connection fails after six repeats.
- Blind relay: an announced relay behind NAT stays reachable while it is idle. It announces to 3 nodes, pings them
  every 3 s, and announces again when they are lost or every 5 min. An announce that no node accepts is retried
  after 3, 6, 12, 24, 48 s, then every 60 s; an announce that fails with an error (suspended node), every 10 s.
  Before, it announced every 10 to 12 min without pings, and the NAT of the relay closed after a few minutes.
- Fix: a relay no longer keeps a pair that ended before its streams were ready, or a pair that failed to open. The
  relay counts a pair as active from the match, so an `unpair` or a closed session always ends it. The relay ignores a
  `pair` with the token of an active pair, and an `unpair` from a session that is not part of the pair.
  In peeroxide-dht: `MatchedPairing::teardown_rx` replaces `BlindRelayServer::mark_active`, and
  `MatchedPairing` is no longer `Clone`.

## 0.1.62

Versions 0.1.60 to 0.1.62 are listed together.

- Server: the reply to a handshake that needs hole punching does not wait for the NAT sampler. The sampler runs in the
  background, as in the JavaScript reference. Only a punch round waits for the samples, and it waits outside the
  server's event loop, so other handshakes and rounds are not delayed. Before, a server behind NAT held each such
  reply for up to 2 s.
- Server: the handshake reply for hole punching lists only the local addresses, as in the JavaScript reference. The
  sampled public addresses go to the punch rounds. A JavaScript client in another subnet no longer takes a sampled
  public address as the LAN address.
- DHT bootstrap: for an `ip@host` entry, the node uses the suggested IP at once. The first background round pings
  it. If the IP is silent, the node resolves the host name and uses that address. If the name does not resolve, the
  suggested IP stays.
- DHT bootstrap: when two entries resolve to the same address and one of them later moves, the shared address stays
  in the list for the other entry. A literal address next to a name that resolves to it stays too.
- LAN discovery: the responder checks the network interfaces every 15 s while it is not paused. After a change of
  network without sleep (for example Wi-Fi to Ethernet), the responder answers on the new interface within 15 s.

## 0.1.59

Versions 0.1.56 to 0.1.59 are listed together.

- `--filemanager --safe-mode`: if a folder has more than 50 000 entries, the page shows the first entries and the line
  "Showing the first N entries. The folder has more entries." The answer is 200. Before, the answer was 500. An error
  when the server reads the folder still gives 500.
- `--filemanager --safe-mode` on Unix: the size of a file in the folder list and the mark that the file is readable
  come from the open folder, not from a path. The read mark uses the mode bits, the owner and the groups of the
  server process. ACLs are not read.
- `--filemanager --safe-mode`: the server discards an unread request body and waits for the client to close in one
  total time limit. Before, each step had its own limit.
- SecretStream: a write that is larger than one frame fails before the cipher state changes. The stream stays usable.
- SecretStream: with `set_timeout`, a write (also on the write half) fails with `TimedOut` after the idle timeout.
- Tests: the keepalive back-off tests count pauses in ping rounds and pass on slow hosts. New tests check that a
  client connection holds its socket while the server is silent. No change in behavior.

## 0.1.55

Versions 0.1.49 to 0.1.55 are listed together.

- `--filemanager --safe-mode`: a failed seek while the server sends a file gives 500.
- `--filemanager --safe-mode`: the server reads the request head and body in linear time. Chunked bodies follow the
  strict framing of Node.js (llhttp): a bad chunk-size line, a bad trailer, a bare LF or a bare CR gives 400 at once.
  The limit of a chunk-size line is 16 KiB.
- `--filemanager --safe-mode`: the folder list is read from an open folder, not from a path. The server reads at most
  50 000 entries. If the folder has more, the answer is 500. A POST that creates a file or a folder works relative to
  the open parent folder.
- `--filemanager --safe-mode`: after a response that closes the connection, the server keeps reading and discards the
  data until the client closes. The idle and total limits stay in force.
- `--filemanager`: if the root is not a plain path (for example `/`), the folder selector shows paths relative to the
  root. With a plain root, the page does not change.
- The stripped binary is about 48 KiB smaller.
- The DHT node does not wait for the bootstrap walk in `mutable_put` and `mutable_get`. With a dead bootstrap node,
  `get` and `put` together take 8 s, before 12 s. A node that starts through a bootstrap host name resolves the name
  again when a query is short of nodes, as `dht-rpc` does.
- A SecretStream that was split into two halves shares one state. Both halves send keepalive and enforce the idle
  timeout. A cancelled read or write loses no bytes.
- The last holepunch round ends the connect on any reply code other than NONE. A peer that does not punch gives a
  failed connect at once, and TRY_LATER is not retried.
- LAN candidates follow the rules of the JS `bogon` library: a private address is a LAN candidate, and a reserved or
  public address is not. After an address on a subnet of the node, the candidate with the most leading octets in
  common comes next.
- libudx: the diagnostic tokens `UDX_DIAG=nof1` and `UDX_FIX=legacy` are removed. The default behavior does not
  change. The node ignores the old tokens.
- libudx: the counter of delivered packets wraps at `u32::MAX`.

## 0.1.48

- `--filemanager --safe-mode`: every response has the headers `X-Content-Type-Options: nosniff` and
  `X-Frame-Options: DENY`.
- `--filemanager --safe-mode`: the server compares one password at a time. After a wrong password it waits 1 s, then it
  sends 401. At most 8 login requests wait; the next one gets 429 with `Retry-After: 1`. A request without a password
  does not wait. Without `--safe-mode`, the behavior does not change.
- `--filemanager` (Unix): the file list examines read access to a file without opening it. Before, a FIFO put in place
  of a file could stop the file list.
- `docs/usage.md` tells how much memory a stream uses when its reader stops: up to 4 MiB of unread data per stream.

## 0.1.44

- New mode `--tcp --udp`: TCP and UDP of one port with one key. `--udp both` is accepted as another spelling. Every
  DHT stream starts with a tag byte, and the server record gets the key `"tagged":true`. The mode works between
  townjump peers only; both sides print a warning in the terminal, with or without `--log`. `info` and `--lookup` show
  the protocol `tcp+udp`. A record `"udp":"both"` without `tagged` stays plain UDP, so a Holesail server started with
  `--udp both` still works with a townjump client. A client follows a clear record: a tagged record gives TCP and
  UDP whatever `--udp` says, and `--tcp --udp` against a TCP or UDP server gives that mode; each case prints a
  notice. The other modes do not change.
- `--safe-mode` of the file manager: a GET of a file with more than one hard link (Unix) or of a file that is not a
  regular file (for example a FIFO) gives 403. Idle limits: 10 s for the request headers, 10 s idle and 120 s total for
  the request body.
- The stripped binary is about 388 KiB smaller.

## 0.1.41

- Receive window with `recv_window_auto`: growth by pressure above 256 KiB is limited to four seconds of the reader's
  speed. Token `rwg0` in `UDX_FIX` returns the old rule.
- The limit of the same gate is at least 8 MiB divided by the number of streams that hold bytes of the node's receive
  budget. Thus a single stream is free of the gate. Token `rwcK` in `UDX_FIX` sets this pool in KiB; `rwc0` turns the
  rule off.
- Token `rwtK` in `UDX_FIX` frees from the gate a reader that took K KiB or more in the last four seconds. By default,
  there is no such threshold.

## 0.1.40

- `--filemanager --safe-mode`: the server accepts a maximum of 32 connections at the same time. Other clients wait in
  the queue of the operating system until a connection closes. Without `--safe-mode`, there is no limit.
- `--filemanager --safe-mode`: the server opens a file first and then examines the open file. It sends the file only if
  the open file is in the root folder and is the file that the request names. Before, a link could replace the file
  between the check and the open, and the server could send a file from outside the root. Without `--safe-mode`, the
  behavior does not change.

## 0.1.36

- New field `StreamLimits.recv_window_auto`: each stream selects its receive window. The window starts at 64 KiB. Then
  it is 4 × the smaller of two values in one round trip: the bytes received and the bytes read. The window doubles when
  more than half of it is in use and the reader keeps up. The maximum is `recv_window_max`. The default does not change:
  without the field, the window is fixed.
- New field `StreamLimits.recv_budget` (bytes): a soft limit for the received and unread bytes of all streams of a node.
  A budget turns on `recv_window_auto`. The node divides the free part of the budget between the streams that hold
  bytes. The minimum window is 64 KiB for each stream.
- Speed with `recv_window_auto`, relative to a fixed 4 MiB window, on a path with a 300 ms round-trip time: 0.92 to
  1.04 for download, 0.88 to 0.95 for upload.
- Budget, 8 streams with slow readers, budget 1 MiB: after the first 5 seconds, the unread total stays between 0.92 and
  1.07 × the budget.
- The budget is not a hard limit. It counts received bytes only. It does not count the windows that the node advertised
  while it was almost empty. When 8 streams started at the same time, the unread total was up to 1.93 × the budget for
  approximately 2 seconds. This value can be higher when more streams start together (not measured).
- With a budget of 64 KiB for each stream and 8 % packet loss, the total speed was 0.93 × the speed without a budget.
- Diagnostics: the `ZR` line (`UDX_DIAG=r`) has two new fields: `nb` (bytes of the budget in use) and `nh` (streams that
  hold bytes). The tokens `rwa4`, `rwa8` and `rwp` of `UDX_FIX` are for diagnostics only.

## 0.1.35

- Pacing: the pacer now keeps the BBR pacing rate exactly. It holds a signed token balance: a send may take the balance
  one packet below zero, and the next refill pays the debt first. The previous pacer, as in the C library, let through at
  least one packet per millisecond on every stream, so a lower BBR rate was not held. `UDX_FIX=nodebt` (or `legacy`)
  turns the change off and restores the previous behavior. The wire format does not change.
- Cleanup: unused dependencies removed from several crates, duplicated test helpers merged, stale comments fixed, and
  the libudx additions documented.

## 0.1.33

- New option `--bind-iface <name|auto>` (macOS and Linux). It binds every UDP socket to one network interface. Traffic
  then bypasses a VPN tunnel device. `auto` picks the interface of the default route and ignores tunnel devices. The
  process exits when that interface changes or disappears. A supervisor can then restart it. The option is off by
  default. Without the option, nothing changes.
- Pacing follows the reference BBR. The pacing rate starts from cwnd / smoothed RTT when the stream has an RTT sample.
  The pacing rate does not drop before the pipe is full. When an app-limited stream restarts sending in ProbeBW, the
  pacing rate returns to its earlier value.
- Fix: loss recovery now ends at the next sequence number to send, as in the reference. Before, it ended one packet
  early. It then restored the congestion window while the last sent packet was still unacknowledged.
- Fix: a server stops a running hole punch when the connection attempt is dropped. Before, it stopped the hole punch
  only after a refusal.
- Fix (DHT): a query that starts while the node is suspended fails at once with `Suspended`. Before, it waited
  forever. A query that suspend cuts off always reports `Suspended`. When you drop a pending `listen`, the server
  returns to idle. The next `listen` is then not refused as already listening.

## 0.1.27

- Fix: when the receiver holds more than 50 out-of-order ranges, an acknowledgement now carries the 50 most recently
  changed ranges instead of the 50 lowest ones. The sender stops resending packets the receiver already has; on a long
  lossy path with a large receive window, resent duplicates fall from about a quarter of the upload to almost none.

## 0.1.26

- Fix: a server reached from the same public address as the client (both behind one home router, the server also
  behind a second NAT such as a virtual machine network) now sends a probe to the client's LAN addresses in every punch
  round. A neighbor on the same LAN connects directly instead of relying on the router to loop traffic back.

## 0.1.25

- Fix: a relay counts a relayed stream as opened only once both ends of the pair are wired, as JavaScript
  blind-relay does. A failure in the middle of wiring no longer leaves the opened and closed stream counters apart.
- Fix: the congestion controller's app-limited mark wraps at 2^32 delivered packets instead of overflowing.
- Homebrew formula check works with Homebrew versions that require `brew trust` for a local tap.
- More tests: relay pairing failures, stream limits on relayed connections, retransmission timeout during ProbeRTT,
  server errors before start.

## 0.1.24

- Fix: a server that accepted a connection now keeps a route back to the client, so it can open new streams to that
  client right away instead of looking the client up in the DHT and punching a new hole.
- Fix: a server whose announcement reached fewer than three relays re-announces after 3, 6, 12, 24, 48 and 60 seconds
  instead of waiting for the next full announcement five minutes later. A server started before its network is up
  becomes reachable within seconds. It keeps pinging the relays it has between these attempts.
- Fix: routes to a peer survive while any punched socket to that peer is alive; a failed attempt or a closed short
  stream no longer drops them.
- Fix: a stream that goes through a relay is closed when the relay session ends, instead of hanging.
- Library API: a server can set its relay addresses after it is created.
- Debug log lines (`peeroxide_dht::hyperdht=debug`, `peeroxide_dht::server=debug`) for handshake replies, dial
  targets and announce results; a warning when a server announcement was accepted by no relay.
- npm channel: `npm install -g townjump` (launcher package with per-platform binary packages).
- The keys and logger crates are independent implementations of a written behavioral spec.
- `CONTRIBUTING.md`: contributions are accepted under Apache-2.0.

## 0.1.20 - first public release

First public version of the port of Holesail 2.4.4.

- CLI `townjump` (help text and messages as in the original): `--live`, `--connect` (and a bare key), `--filemanager`,
  `--lookup`, `--help`, `--version`; options `--host`, `--port`, `--udp`, `--public`, `--key`, `--force`, `--log`.
- `--version` prints `2.4.4 (townjump <version>)`; the patch number grows with every merge into `main`.
- Wire- and key-compatible with JavaScript Holesail 2.4.4 (TCP and UDP, private and public keys).
- Web file manager, a port of livefiles 1.1.0, with the hardened `--safe-mode` (townjump only).
- `--save-nodes`, `--save-nodes-ttl`, `--save-nodes-every`: keep the DHT routing table between runs (townjump only).
- Local network discovery over IPv4 multicast, off with `TOWNJUMP_LAN_DISCOVERY=0` (townjump only).
- DHT layer: a patched fork of peeroxide (`fork/peeroxide`).
- Library API: `ServerOpts` / `ConnectOpts` relay options (`relay_through`, `relay_addresses`, `holepunch`),
  `DhtConnection::relay_path`, `Dht::connect_direct` and `Dht::local_port`, `DhtConnection::remote_addr` and
  `DhtConnection::rtt`, `NodeMode::firewalled`.
- Reference vectors and an interop test harness against JavaScript Holesail.
- Release archives for macOS, Linux (x86_64, aarch64, ARMv7, MIPS, MIPSEL), Windows and Termux; Homebrew, winget,
  Debian, OpenWrt, Keenetic and Docker channels.
