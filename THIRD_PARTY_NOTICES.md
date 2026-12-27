# Third-party notices

This project is licensed under AGPL-3.0-only (see `LICENSE`). It includes or derives from the following third-party material.

## peeroxide (vendored, modified)

- Location: `fork/peeroxide/`
- Upstream: https://github.com/Rightbracket/peeroxide, tag `peeroxide-v1.7.3`
- License: `MIT OR Apache-2.0` (texts in `fork/peeroxide/LICENSE-MIT` and `fork/peeroxide/LICENSE-APACHE`)
- The fork carries our changes; they are listed in `fork/peeroxide/FORK.md`. Upstream's own notices for the
  projects it studied are kept in `fork/peeroxide/THIRD_PARTY_NOTICES`.

## livefiles 1.1.0

- Upstream: https://github.com/holesail/livefiles
- License: GPL-3.0 (compatible with AGPL-3.0 under section 13 of both licenses)
- Used for: `crates/townjump-filemanager/src/page/logo.txt` and the resources of the file manager web page, which the
  `--filemanager` mode serves in the same form as the JavaScript implementation.

## hyper-cmd-lib-net 1.1.2

- Upstream: https://github.com/holesail/hyper-cmd-lib-net
- License: Apache-2.0 (the text is in `licenses/Apache-2.0.txt`)
- The `townjump-pipe` crate is a Rust rewrite of this JavaScript package, with changes. The `NOTICE` file of the package:

    Copyright 2025 LIVEPORT P2P SOLUTIONS LTD.

    Licensed under the Apache License, Version 2.0 (the "License");
    you may not use this file except in compliance with the License.
    You may obtain a copy of the License at

        http://www.apache.org/licenses/LICENSE-2.0

    Unless required by applicable law or agreed to in writing, software
    distributed under the License is distributed on an "AS IS" BASIS,
    WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
    See the License for the specific language governing permissions and
    limitations under the License.

## z32 1.1.0

- Upstream: https://github.com/mafintosh/z32
- The z-base-32 module of the `townjump-keys` crate (`crates/townjump-keys/src/z32.rs`) is based on this JavaScript package.
- License: MIT, quoted in full:

    The MIT License (MIT)

    Copyright (c) 2022 Mathias Buus

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of this software and associated documentation files (the "Software"), to deal
    in the Software without restriction, including without limitation the rights
    to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
    copies of the Software, and to permit persons to whom the Software is
    furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in
    all copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
    THE SOFTWARE.

## Independent implementations

The `townjump-keys` crate (except its z-base-32 module, which is based on the MIT-licensed `z32` package) and the
`townjump-logger` crate are an independent implementation based on the behavioral specification in `docs/spec/`,
written without access to any other implementation.

## Reference implementation (not included)

The JavaScript Holesail 2.4.4 and its dependencies are the behavioral reference. They are not part of this
repository; `interop/setup-js.sh` downloads them from npm into the ignored `.tmp/` directory for the interop tests only.
