# Server record in the DHT: publishing, reading, `--lookup`

Sources: `holesail-server/index.js:HolesailServer.put`, `HolesailServer.get`,
`holesail-client/index.js:HolesailClient.get`,
`HolesailClient.ping`, `holesail/src/index.js:Holesail.lookup`. The layer below:
`hyperdht/index.js:HyperDHT.mutablePut`,
`HyperDHT.mutableGet`. This document is based on reading the code; behavior on a live network has not been verified.

## What is stored in the DHT

One mutable record per server, signed with the server's Ed25519 key (`keyPair`,
[connection-string.md](connection-string.md)):

- Address in the DHT: `target = blake2b-256(publicKey)` (32 bytes, `crypto_generichash` without a key). Records are
  looked
  up by it on the nearest nodes.
- Signature: it covers `(seq, value)`. The hyperdht layer signs and verifies (`Persistent.signMutable`,
  `Persistent.verifyMutable`); holesail does not call them.
- `seq` is an unsigned integer that grows with every change of the value.
- `value` is the UTF-8 bytes of the string `JSON.stringify({ host, udp, port })` in THIS key order. Keys with the value
  `undefined` do not reach the JSON.
  - The values are as they came from the flags, without type coercion (quirk 5, quirk 6).
  - `host` is the string of the server's target address (default `127.0.0.1`).
  - `port` is a number from minimist.
  - `udp` is `true`, `undefined` (no key), the string `'false'`, a number, etc.
  - Example: `{"host":"127.0.0.1","udp":true,"port":3000}`. Without `--udp`: `{"host":"127.0.0.1","port":3000}`.
  - For `--filemanager`: the filemanager's port and its host.
- **townjump only: `--tcp --udp` (or `--udp both`).** A townjump server in this mode writes `udp` as the string `both`
  and adds a fifth key `tagged: true` after `port`: `{"host":"127.0.0.1","udp":"both","port":53,"tagged":true}`. The
  marker says that every DHT stream starts with a tag byte ([pipe.md](pipe.md), «TCP and UDP behind one key»). Servers
  in the other modes write the record exactly as above, without `tagged`.
- Size limit: the comment in the `put` code says 1 KB. The lower layer does the real check (not verified).
- The record contains NEITHER the key NOR the secret `K`. In private mode the record address is derived from
  `sha256(K)`, so only someone who knows `K` can find the record.

## Publishing (`HolesailServer.put(data)`)

`data` is the string above. `null`/`undefined` gives `Error('data cannot be undefined')`. The order:

1. DEBUG `Putting DHT record: <data>` and `Incoming data type: string, value: <data>`.
2. `data = Buffer.from(data)`. DEBUG `Checking for existing DHT record`.
3. `old = await get({ latest: true })` — a read by its OWN public key. A found record is logged at DEBUG
   `Existing DHT record found: seq=<n>, value=<text>`.
4. Choosing `seq`:
   - no record: `seq` is unset and `mutablePut` substitutes `0` (`opts.seq || 0`); DEBUG
     `No existing DHT record found, creating new`;
   - a record exists, `old.value == null`: `old.seq + 1` (DEBUG `oldRecord.value is null or undefined`);
   - a record exists, the value bytes are EQUAL to the new ones: `seq = old.seq` (the same version, the record is
     simply republished); otherwise `old.seq + 1`. DEBUG `Existing record found, putting with seq: <n> (same: <true|false>)`.
5. `mutablePut(keyPair, data, { seq })`:
   - a walk over the nearest nodes with a `MUTABLE_GET` request (value `0`);
   - then a `MUTABLE_PUT` request to every node that answered, with the signed `{ publicKey, seq, value, signature }`
     and the node's token;
   - it returns `{ publicKey, closestNodes, seq, signature }`; DEBUG `DHT put completed with seq: <n>`.
6. `put` does not track network errors. A request with no responding nodes completes silently (per the source; not
   confirmed by a live check).

Schedule:
- The first `put` is inside `start`, before the banner (quirk 8).
- Then, every 50 minutes (`50 * 60 * 1000` ms), a `put` with the SAME value (the same `seq` if the read sees the
  record). DEBUG `Refreshing DHT record: <data>`.
- An error inside the timer is not caught (an unhandled rejection, code 1).

## Reading (client)

`HolesailClient.get(opts)` → `dht.mutableGet(publicKey, opts)`. `publicKey` is the public key of the CLIENT pair
([client.md](client.md)). In private mode it matches the server's key. In public mode it comes from the `z32.decode`
key.

`mutableGet` in hyperdht 6.34.0: `latest = opts.latest !== false`. By default (`{}` and `{ latest: true }` are the same)
the walk covers ALL nodes that answered. Replies with a wrong signature, and replies with `seq` below `opts.seq || 0`,
are discarded. Of the rest, the record with the highest `seq` is taken. The value is a Buffer; holesail converts it to
a UTF-8 string. Empty gives `null`.

Requirement for the peeroxide fork: `mutable_get(pk, seq)` in peeroxide 1.7.3 returns the FIRST verified reply. When
replicas diverge it returns a stale record. A default `latest` mode (as in JS) is required at least for the client read
and the read before `put`. Otherwise the "read, then `seq + 1`" scheme may understate `seq`.

## `--lookup` (`Holesail.lookup` → `HolesailClient.ping`)

Output and codes: [cli.md](cli.md) (the `--lookup` section), quirk 14. The algorithm:

1. `urlParser(url)` → `{ key, secure }` ([connection-string.md](connection-string.md)).
2. `secure` truthy: `argKey = z32(sha256(key))`. Otherwise `z32.decode(key)` for validation; an error gives
   `Error('Invalid key format: <key>')`.
3. `ping(argKey)` (a new `HyperDHT` with a random identity, destroyed afterwards): `keyBuffer = z32.decode(argKey)`.
   - Attempt A "as private": `publicKey = HyperDHT.keyPair(keyBuffer).publicKey`, then
     `mutableGet(publicKey, { latest: true })`. `keyBuffer` is taken as a seed, so it must be 32 bytes long; otherwise
     an exception.
   - If there is no result, attempt B "as public": `publicKey = keyBuffer`, the same request.
   - In each attempt the value is parsed with `JSON.parse`. Invalid JSON is silently skipped (the attempt counts as
     empty). On success `result.protocol = result.udp ? 'udp' : 'tcp'`.
   - Result: the parsed record with `protocol` added, or `null`.

   Non-obvious (verified by `testvectors/probes-js/client.cjs`): `result = JSON.parse(...)` comes BEFORE the assignment
   of `protocol`.
   - A `null` record: the assignment fails inside the `try` and the attempt is empty.
   - A primitive record (`5`, `true`, `"str"`; also `0`, `""`, `false` if there is no second attempt): `ping` returns
     it as is.
   - Arrays (`[]`, `[1]`) are returned as arrays. `{}` gives `{"protocol":"tcp"}`.
   - `Holesail.lookup` on a primitive record throws `TypeError` (`result.secure = …` in the class's strict mode).
   - `LookupRecord` must hold any JSON value, and the `--ping` output must match JS byte for byte.
4. `lookup`: `result = ping(...) || {}`, then `result.secure = secure` (`true` or `undefined`). The "Private" mark in
   the
   output is the mark from the URL, NOT what attempt A or B found.
5. The CLI prints the fields `host`, `port`, `protocol`, `secure`.
   - A missing record yields `{}` (an empty result). The "No record found…" branch does not fire; see [cli.md](cli.md).
   - Any exception gives `Error during lookup:` and code 0.

## What the client does with the record

The client merges `port`/`host`/`udp` with the flags ([client.md](client.md), quirk 11). The record is used ONLY by the
client and `--lookup`. The server does not read it when accepting connections.

townjump only. The client mode is chosen from the flag and the record (`client_transport` in `townjump-jsval`).

- The client takes the `both` mode from the record only if `udp` is the string `both` **and** `tagged` is `true`.
- A record `"udp":"both"` without the marker comes from a Holesail server, where the string is just a truthy `udp`. It
  gives plain UDP, as in JS.
- A tagged record wins over the flag. A flag other than `both` (`--udp`, `--no-udp`) is ignored with the notice "the
  server forwards TCP and UDP; the client ignores its --udp flag and uses both".
- The flag `both` (`--tcp --udp`, `--udp both`) follows a plain TCP or UDP record, with the notice "the server forwards
  TCP only; the client ignores --tcp --udp" (or "UDP only"). It wins when there is no record or the record is
  `"udp":"both"` without `tagged`.
- In every other case the flag overrides the record, as in JS.
- `--lookup` reports `protocol` = `tcp+udp` for a tagged record and `udp` for an untagged one.
