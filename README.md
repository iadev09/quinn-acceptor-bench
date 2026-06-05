# Quinn Acceptor Bench

Local handshake benchmark harness for Quinn 0.12 with the staged rustls QUIC
acceptor path.

The benchmark stays narrow:

- no HTTP or H3 layer
- no request/response cycle
- no client authentication
- one `localhost` certificate
- session resumption and 0-RTT are disabled
- Quinn uses the `server-config-acceptor` branch
- rustls uses upstream `rustls/rustls` main

## Modes

`single-config` uses Quinn's normal incoming accept path.

`acceptor-default` waits for the staged ClientHello acceptor, then continues
with the endpoint's default server config.

`acceptor-selected` uses the `ServerConfigSelector` helper to select a prebuilt
`Arc<ServerConfig>` from the rustls `ClientHello`.

```rust
struct Selector {
    config: Arc<quinn::ServerConfig>,
}

impl quinn::ServerConfigSelector for Selector {
    type Error = Infallible;

    async fn select_server_config<'a>(
        &'a self,
        hello: rustls::server::ClientHello<'a>,
    ) -> Result<Option<Arc<quinn::ServerConfig>>, Self::Error> {
        Ok(hello
            .server_name()
            .is_some_and(|name| name.as_ref() == "localhost")
            .then(|| self.config.clone()))
    }
}

let connecting = incoming.accept_with_selector(&selector).await?;
let connection = connecting.await?;
```

The useful comparison is `acceptor-selected` minus `acceptor-default`: both use
the staged ClientHello path, but only the selected path runs the selector helper
and continues with the selected config.

Example local 1000-sample run for the staged ClientHello path:

| provider | staged path | mean |
| --- | --- | ---: |
| `aws-lc` (PQ) | default `ServerConfig` (`acceptor-default`) | 377 us |
| `aws-lc` (PQ) | selected `ServerConfig` (`acceptor-selected`) | 393 us |
| `ring` | default `ServerConfig` (`acceptor-default`) | 290 us |
| `ring` | selected `ServerConfig` (`acceptor-selected`) | 304 us |

Both staged paths wait for ClientHello. In this run, selecting a `ServerConfig`
through the helper stayed in the same range as continuing with the default
`ServerConfig` for both providers.

## Providers

Run both rustls providers:

- `aws-lc` (PQ)
- `ring`

```bash
cargo run -p quinn012-rustls024 --release -- \
  --provider aws-lc \
  --mode acceptor-default \
  --samples 1000 \
  --concurrency 1

cargo run -p quinn012-rustls024 --release -- \
  --provider aws-lc \
  --mode acceptor-selected \
  --samples 1000 \
  --concurrency 1

cargo run -p quinn012-rustls024 --release -- \
  --provider ring \
  --mode acceptor-default \
  --samples 1000 \
  --concurrency 1

cargo run -p quinn012-rustls024 --release -- \
  --provider ring \
  --mode acceptor-selected \
  --samples 1000 \
  --concurrency 1
```

For the same local matrix in CSV form:

```bash
bash scripts/run-smoke.sh
```

Use `--fresh-client` when checking that a result is not caused by client
endpoint reuse.
