# Stream piping: `@holesail/hyper-cmd-lib-net` 1.1.2

Sources: `@holesail/hyper-cmd-lib-net/index.js:connPiper`, `createTcpProxy`, `pipeTcpServer`, `createUdpFramedProxy`,
`pipeUdpFramedServer`. The module also exports `UdpSocket`, `UdpConnPiper`, `udpPiper`, `udpConnect`. holesail does NOT
use them, so there is no need to implement them.

The layer below is the peeroxide fork: the encrypted duplex stream of a DHT connection, `dht.connect` and the server's
incoming `c`. Here it is a "byte stream with the events `data`, `end`, `error`, `close` and the methods `write`, `end`,
`destroy`". UDP sockets in JS are `bare-dgram` (compatible with Node `dgram`), family `udp4`.

## TCP: `connPiper(connection, dst, opts, stats)`

Pipes TWO streams together:
- `connection` is a local TCP socket on the client side and a DHT stream on the server side;
- `loc = dst()` is a new DHT connection on the client side and a new TCP connection to the target service on the server
  side.

Behavior:
- `dst()` returned `null`: WARN log `Connection rejected (null destination)`, `connection.destroy()`,
  `stats.rejectCnt += 1`, exit. Holesail never returns `null`.
- Otherwise `stats.locCnt += 1`, `stats.remCnt += 1`. The counters are created as zero by default and decremented on
  destruction. The CLI shows them nowhere.
- Data: `loc.on('data', d) → connection.write(d)` and `connection.on('data', d) → loc.write(d)`. The return value of
  `write` is not checked. There are no pauses and no buffer limit.
- Half-close: `loc` `end` → `connection.end()`; `connection` `end` → `loc.end()`. A half-close is propagated. TCP
  sockets have `allowHalfOpen: true`, so the opposite end keeps working until it is closed.
- Destruction (once): any `error` or `close` of either stream calls `destroy(err)`: counters −1, `loc.end()`,
  `connection.end()`, `loc.destroy(err)`, `connection.destroy(err)`, then `opts.onDestroy?.(err)`. Closing one side
  destroys both at once; data in flight may be lost.
- An error connecting to the target service (`ECONNREFUSED` on the server) is an `error` on `loc`. It leads to
  destruction and the DHT stream is closed; the client sees the close.
- Returns `{}`.

Log:
- INFO `Starting TCP connection piper`.
- DEBUG `Data from local to remote: <n> bytes` (data from `loc`) and `Data from remote to local: <n> bytes` (data from
  `connection`). `n` is the length of the `data` chunk. The "local/remote" labels are fixed relative to
  `loc`/`connection`, so on the client side they read as reversed.
- DEBUG `Local end, ending connection`, `Connection end, ending local`.
- INFO `Connected` (the `connect` event on `loc`; a DHT stream may lack the event).
- INFO `Destroying connection piper` (+ ` due to error: <msg>`).

### Client: `createTcpProxy(listenOpts, connectRemote, piperOpts, stats, onListen)`

`net.createServer({ allowHalfOpen: true }, c => connPiper(c, connectRemote, piperOpts, stats))`;
`proxy.listen(port, host, onListen)`.

- A `listen` error is an unhandled `error` (code 1).
- There is no limit on the number of connections.
- For every accepted socket `connectRemote()` is called at once, before the DHT handshake completes. The stream buffers
  data written before readiness.

### Server: `pipeTcpServer(remoteStream, localOpts, piperOpts, stats)`

`connPiper(remoteStream, () => net.connect({ port: +localOpts.port, host: localOpts.host, allowHalfOpen: true }), …)`.

- The port is converted to a number by unary plus.
- The host is as is (a name or an address).
- The options `isServer`, `compress` are ignored.
- The socket buffers data from the client until the local connection is established.

Not set: timeouts, keepalive, `noDelay` (Node default — Nagle is on), buffer limits.

## UDP: the frame

Datagrams travel over the reliable ordered DHT stream as frames:
`[length: 4 bytes, big-endian, unsigned][datagram body]`.
The length covers the body only. An empty datagram is a frame of length 0 (received and sent as an empty datagram).

Receiver loop: it accumulates bytes in a buffer. While `buffer ≥ 4` it reads the length `L`. If `buffer < 4 + L` it
waits. Otherwise it hands out the body `[4, 4+L)` and discards `4+L` bytes.

The stream keeps frames in order: datagrams arrive reliably and in order. UDP loss and reordering disappear;
head-of-line blocking is possible.

**Truncation to 2048 bytes.**
- The frame does not limit the length. But a datagram that holesail receives on the local UDP socket (client: from the
  application, server: the service's reply) is truncated to 2048 bytes and the remainder is lost. This is how
  `bare-dgram` over `udx-native` works: a 4000-byte datagram arrives as 2048 bytes.
- The Rust version reproduces this, following the principle of matching holesail exactly.
- The Rust receive loops take a datagram of any size whole into a 64 KiB buffer and cut it to 2048 bytes after
  reception, as libuv does (`uv__process_udp_recv_req` hands over an oversized datagram truncated).
- With a 2048-byte buffer, `recv_from` on Windows fails with WSAEMSGSIZE (10040) and loses both the datagram and its
  sender address.

### Client: `createUdpFramedProxy(listenOpts, connectRemote, logger, onBind)`

- One local `udp4` socket: `bind(port, host, onBind)`.
- An asynchronous socket error: ERROR log `Proxy socket error: <stack>` and `close()` of the socket. The process does
  NOT
  crash (unlike TCP).
- `bind` on a busy port does not get here. It throws SYNCHRONOUSLY from `createUdpFramedProxy` (`Error`,
  `code: 'EADDRINUSE'`, `message: 'address already in use'`), with no log and no `onBind` (confirmed with
  `js/pipe.cjs`).
- On Windows, the ICMP echo of our own send to a closed local UDP port is not a socket error. The codes are
  WSAECONNRESET 10054, WSAECONNABORTED 10053, WSAENETRESET 10052.
  - libuv (`src/win/udp.c`, `uv__process_udp_recv_req`) skips 10054 and 10052, and libudx drops negative reads, so the
    JS loop never ends on them.
  - On 10053 libuv stops receiving (`uv_udp_recv_stop`) and the JS socket goes silently deaf.
  - The Rust receive loop skips all three and keeps reading (a deliberate deviation for 10053: a deaf socket is worse).
    It logs one DEBUG line per skipped echo and pauses 10 ms between reads after 256 echoes in a row.
- The `clients` map: the key is `"<address>:<port>"` of the datagram's sender.
  - The first datagram from a new sender creates `remoteStream = connectRemote()`: a separate DHT connection per local
    sender, without `reusableSocket`. It also creates an entry `{ remoteStream, rinfo, buffer }`.
  - Replies from the stream are parsed into frames and sent with `proxySocket.send(body, rinfo.port, rinfo.address)` to
    THIS sender (the address is remembered from the first datagram).
  - A send error: ERROR log `Send error to <id>: <stack>`.
- Every datagram from the sender is written to its `remoteStream` as a frame.
- `remoteStream` `error`: ERROR log `Remote error for <id>: <stack>`, the entry is removed, the stream is destroyed.
  `close`: DEBUG `Remote close for <id>`, the entry is removed.
- There is no idle timeout and no limit on the number of senders.
- DEBUG log: `UDP message from <id>: <n> bytes`, `UDP response for <id>: <n> bytes`.
- Returns `{ proxySocket, clients }`; the client's `destroy` closes the socket and destroys the streams.

### Server: `pipeUdpFramedServer(remoteStream, localOpts, logger, stats)`

- For EACH incoming DHT connection: one local socket of its own, implicitly bound (`udp4`; the system chooses the port
  on the first send).
- From the stream: frames are parsed in a loop and sent with `localSocket.send(body, +localOpts.port, localOpts.host)`.
  An error gives ERROR `Send error to local: <stack>`.
- From the socket: any received datagram (from any address, no filter) is packed into a frame and written to the
  stream. DEBUG `Data from local to remote: <n> bytes`, `Data from remote to local: <n> bytes` (for a stream chunk). The
  sizes are in "Clarifications".
- Closing:
  - stream `end`: close the socket;
  - socket `close`: `remoteStream.end()`;
  - stream `error`: close the socket;
  - socket error: ERROR `Local UDP socket error: <stack>` and `remoteStream.destroy(err)` (the handler is attached
    twice).
- The same ICMP echo (10054/10053/10052) after a send to a closed service port is not a socket error. The receive loop
  skips it and keeps reading (see the client for 10053 and the DEBUG line).
- The receive buffer is 64 KiB per incoming DHT connection.
- Closing the stream (`destroy`) without `end`/`error` does NOT close the socket, because the stream has no `close`
  handler. This is per the source; it is not verified at runtime and not reachable from holesail except by a DHT drop.
- `stats` is not used for UDP.

## Clarifications (from `testvectors/probes-js/pipe.cjs`)

- **The size in `Data from … bytes`.**
  - `Data from remote to local: <n>` (on the server) is the length of the WHOLE stream CHUNK, with the 4-byte headers.
    The frame `hello` (4 + 5) gives `9`. Two frames (`a`, `bb`) in one chunk give `11`. The line is written for every
    chunk before frame parsing.
  - `Data from local to remote: <n>` is the length of the datagram WITHOUT the header (`12345` gives `5`), while
    4 + n = 9 goes into the stream.
  - In `connPiper` `n` is the chunk length (`5`, `7`).
  - On the client TCP proxy the directions are those of `loc` = the DHT stream. A reply from DHT (6 bytes) gives
    `local to remote: 6`. Bytes from the local socket (4) give `remote to local: 4`.
- **UDP server, stream error:** `error` → the socket is closed → the socket's `close` fires → `remoteStream.end()`.
  After that no datagrams go to the service (0 new). The stream's `end` → the socket is closed → also
  `remoteStream.end()`, and the stream events `end`, `finish`, `close`.
- **UDP client proxy, the sender stream's end:** `end` (FIN) does not remove the `clients` entry and writes no line.
  Removal and DEBUG `Remote close for <id>` come only from the stream's `close` (`destroy`). Rust matches JS: the client
  is removed when the stream closes entirely, not on read EOF. The Rust reader EOF distinguishes a clean end from a
  break and an error.

## TCP and UDP behind one key (townjump only)

The mode `--tcp --udp` (or `--udp both`) serves TCP and UDP of one port number with one key. It changes the stream
format, so it is not compatible with Holesail. The other modes stay as described above.

- **Tag.** The first byte of every DHT stream says what the stream carries: `0x01` a TCP connection, `0x02` a UDP
  sender.
  The rest of the stream is the TCP bytes or the UDP frames as described above. The tag is neither `0x00` (the first
  byte
  of a Holesail UDP frame) nor printable ASCII nor `0x16` (TLS), so a Holesail peer is refused, not forwarded with a
  byte
  missing.
- **Client.** It listens on the TCP and the UDP port of the same number (with port `0` the UDP socket takes the port the
  system gave to TCP). For each new DHT stream it writes the tag right after the connect and flushes it, so that a
  service that speaks first (SSH, SMTP) is not left waiting. If the UDP bind fails, the TCP socket is closed and the
  error is fatal.
- **Server.** It reads the tag before it opens anything locally. A stream with an unknown tag, a stream that ends before
  the tag, or a stream with no tag within 30 s is closed, and the server logs a WARN `Connection dropped: <reason>`.
  A valid tag starts the TCP pipe or the UDP frame server of the same local port.
- **Warning.** At start the server, and after the mode is chosen the client, log one WARN line:
  `TCP+UDP mode (--tcp --udp) works only between townjump peers; Holesail clients and servers cannot use it`.

## What must not change in a port

Keep these as they are:
- the frame format;
- "one DHT connection per TCP connection / per UDP sender";
- "one UDP socket per incoming connection" on the server;
- the TCP half-close;
- destruction of both sides on `error`/`close` of either.

Not part of the contract (can be improved without losing wire compatibility): the absence of backpressure.
