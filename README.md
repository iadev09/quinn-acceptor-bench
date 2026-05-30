# Quinn Acceptor Bench

Local handshake benchmark harness for comparing Quinn's normal accept path with
the staged rustls QUIC acceptor path.

The current setup intentionally keeps the benchmark narrow:

- no HTTP or H3 layer
- no request/response cycle
- no client authentication
- one `localhost` certificate
- session resumption and 0-RTT are not used
- 0.12/rustls-0.24 uses local path dependencies
- 0.11/rustls-0.23 uses the published Quinn crate line

The measured CSV timings are client-side full QUIC/TLS handshake timings:
`Endpoint::connect(...).await` starts the handshake and returns only after the
client has a `Connection`.

Run the 0.12 modes:

```bash
cargo run -p quinn012-rustls024 --release -- --mode single-config --samples 1000 --concurrency 1
cargo run -p quinn012-rustls024 --release -- --mode acceptor-default --samples 1000 --concurrency 1
cargo run -p quinn012-rustls024 --release -- --mode acceptor-selected --samples 1000 --concurrency 1
```

Run the 0.11 single-config baseline:

```bash
cargo run -p quinn011-rustls023 --release -- --samples 1000 --concurrency 1
```

Run the small local smoke matrix:

```bash
bash scripts/run-smoke.sh
```

The smoke script uses 100 measured samples. It is intended to reproduce the
small summary table below without running a long benchmark.

Run the phase smoke matrix:

```bash
bash scripts/run-phase-smoke.sh
```

That prints the same client-side full handshake summary, plus server-side phase
summaries such as `server-acceptor-await`, `server-continue-setup`, and
`server-continue-handshake`.

## Current Signal

The staged acceptor path is now in the same range as the normal Quinn 0.12 /
rustls 0.24 accept path.

The important result is the default AWS-LC provider path. That provider offers
`X25519MLKEM768` by default, which makes the ClientHello large enough to span
multiple Initial packets. The staged acceptor path now handles that case without
falling out of the normal handshake timing range.

Client-side full handshake timings:

| mode | samples | min | mean | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Quinn 0.12 / rustls 0.24 single-config accept path | 100 | 354 us | 476 us | 491 us | 592 us | 619 us | 619 us |
| Quinn 0.12 / rustls 0.24 staged acceptor, default config | 100 | 342 us | 469 us | 478 us | 630 us | 687 us | 687 us |
| Quinn 0.12 / rustls 0.24 staged acceptor, selected config | 100 | 352 us | 527 us | 559 us | 773 us | 900 us | 900 us |
| Quinn 0.12 / rustls 0.24 staged acceptor, selected config, `--x25519-only` | 100 | 253 us | 321 us | 314 us | 428 us | 448 us | 448 us |

The selector-specific cost is not isolated by this harness. Comparing staged
accept with the endpoint default config against staged accept with a prebuilt
selected `Arc<ServerConfig>` keeps both paths in the same sub-millisecond range:

| comparison | mean | p50 | p95 | p99 |
| --- | ---: | ---: | ---: | ---: |
| selected config minus default config | +58 us | +81 us | +143 us | +213 us |

As a cache/reuse check, the same 0.12 modes were also run with `--fresh-client`,
which creates a new client endpoint for every sample. TLS resumption is disabled
and the server sends no TLS 1.3 tickets in either case. The fresh-client run
still keeps the three modes in the same range:

| mode | samples | min | mean | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single-config, `--fresh-client` | 100 | 363 us | 502 us | 514 us | 872 us | 901 us | 901 us |
| staged acceptor default, `--fresh-client` | 100 | 394 us | 542 us | 534 us | 678 us | 738 us | 738 us |
| staged acceptor selected, `--fresh-client` | 100 | 355 us | 481 us | 511 us | 585 us | 646 us | 646 us |

Server-side phase timings after the fix:

| phase | samples | min | mean | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `server-handshake-total` | 100 | 330 us | 504 us | 544 us | 760 us | 816 us | 816 us |
| `server-acceptor-await` | 100 | 25 us | 82 us | 94 us | 192 us | 246 us | 246 us |
| `server-continue-setup` | 100 | 82 us | 95 us | 95 us | 107 us | 113 us | 113 us |
| `server-continue-handshake` | 100 | 219 us | 326 us | 348 us | 469 us | 507 us | 507 us |

The `--x25519-only` run is a useful diagnostic, not a proposed workaround. It
shrinks the ClientHello so it fits in the first Initial packet, and the
`server-acceptor-await` phase drops to only a few microseconds. That confirmed
that the delay was caused by the multi-packet ClientHello path, not by rustls
ClientHello parsing or server config selection.

## Discovery Notes

Use this as the canonical staged API example. Callers that need
ClientHello-based config selection can inspect the rustls `ClientHello`;
callers that do not select a config can continue with the endpoint/default
server config:

```rust
let accepted = incoming.acceptor()?.await?;

let connection = match selector(accepted.client_hello()) {
    Some(config) => accepted.accept_with(config)?.await?,
    None => accepted.accept()?.await?,
};
```

Initial measurements showed a roughly 28-30 ms delay only on the staged acceptor
path. Server-side phase timing narrowed the delay to this await:

```rust
incoming.acceptor()?.await?
```

One pre-fix local run looked like this:

| mode | samples | min | mean | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| staged acceptor, before pending Initial ACK handling | 50 | 27.587 ms | 28.743 ms | 28.621 ms | 29.811 ms | 30.835 ms | 30.835 ms |

Server-side phase timing for the same problem pointed at the staged acceptor
await:

| phase | samples | min | mean | p50 | p95 | p99 | max |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `server-acceptor-await`, before fix | 50 | 26.992 ms | 28.137 ms | 28.028 ms | 29.214 ms | 29.916 ms | 29.916 ms |

The continuation phase after `Accepted` was already fast. That ruled out the
selector closure and the selected config continuation as the main cost.

The `--x25519-only` experiment then removed the delay, which pointed at
ClientHello packetization. With AWS-LC defaults, the hybrid
`X25519MLKEM768` key share produces a multi-packet ClientHello. The staged path
had not yet created a full Quinn `Connection`, so it also had not created the
normal Initial packet-space machinery that would ACK the first Initial packet.
Before the pending Initial ACK fix, the staged acceptor path waited for the
second ClientHello fragment via packet loss recovery timing. After the fix,
Quinn ACKs Initial packets while the connection is still in the staged
ClientHello acceptor state.

A throwaway Initial ACK probe confirmed the hypothesis: ACKing the first Initial
made the second ClientHello fragment arrive immediately. That probe was only a
diagnostic step; the fix is to preserve the relevant Initial state while the
connection is still staged.

The Quinn-side fix keeps a small pending Initial state in the staged acceptor:

- track received Initial packet numbers for ACK generation
- allocate and route a server local CID while still staged
- send ACK-only Initial packets when ClientHello is incomplete
- carry the consumed CRYPTO offset into the final `Connection`
- carry the next Initial packet number into the final `Connection`

A request/response benchmark is still useful, but it should be separate. It
would answer a different question: how much this handshake cost affects a real
short-lived request cycle, especially when connections are not reused.

Use `--trace-phases` on the 0.12 runner to inspect this locally:

```bash
cargo run -p quinn012-rustls024 --release -- \
  --mode acceptor-selected \
  --samples 3 \
  --warmup 0 \
  --concurrency 1 \
  --trace-phases
```

Use `--fresh-client` to create a new client endpoint for each sample when
checking that a result is not caused by client endpoint reuse.
