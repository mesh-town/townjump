# Holesail 2.4.4 CLI reference

Captured from the JS CLI without a network: `hyperdht` is replaced by `mock-dht.cjs`, which writes a trace of DHT calls.
`run-matrix.mjs` runs 95 cases and writes `cli-matrix.json` (arguments → stdout, exit code, trace);
`gen-matrix-md.mjs` makes `docs/spec/holesail/cli-matrix.md` from it, `show.mjs` prints the cases.
The absolute path of the project root in `stdout` and `stderr` (Node stacks) is recorded as `<root>`, so the file does
not depend on the machine.

- `keyderivation-vectors.*`, `minimist-vectors.*`: vectors of key derivation and argument parsing.
  `minimist-vectors.*` has 149 records: 114 general cases and 35 for `Object.prototype` names (all throw `TypeError`;
  they are at the end of the list).
- `node-port-vectors.json`: what Node 24.4 throws on a non-numeric port (`net.connect({ port })`, `listen`, unary `+`).
  `testvectors/probes-js/jsval.cjs` captures it.

For a map of the files and how to read them, see `docs/spec/holesail/README.md`, section "Reproduction artifacts".
