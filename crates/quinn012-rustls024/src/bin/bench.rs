use std::{
    borrow::Cow,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use bench_common::{Mode, Summary};
use clap::Parser;
use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use rustls::{
    RootCertStore,
    crypto::{CryptoProvider, Identity, kx::SupportedKxGroup},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use tokio::sync::{Semaphore, mpsc};

const ALPN: &[u8] = b"quinn-acceptor-bench";
static X25519_ONLY: &[&dyn SupportedKxGroup] = &[rustls_aws_lc_rs::kx_group::X25519];

#[derive(Debug, Parser)]
struct Opt {
    #[arg(long, value_enum, default_value_t = Mode::SingleConfig)]
    mode: Mode,

    #[arg(long, default_value_t = 1_000)]
    samples: usize,

    #[arg(long, default_value_t = 100)]
    warmup: usize,

    #[arg(long, default_value_t = 1)]
    concurrency: usize,

    #[arg(long, default_value = "127.0.0.1:0")]
    listen: SocketAddr,

    #[arg(long)]
    csv: bool,

    #[arg(long)]
    trace_phases: bool,

    #[arg(long)]
    phase_csv: bool,

    #[arg(long)]
    fresh_client: bool,

    #[arg(long)]
    x25519_only: bool,
}

#[derive(Clone, Copy, Debug)]
struct ServerPhase {
    handshake_total: Duration,
    acceptor: Option<Duration>,
    continue_setup: Option<Duration>,
    continue_handshake: Option<Duration>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let opt = Opt::parse();
    anyhow::ensure!(opt.samples > 0, "--samples must be greater than zero");
    anyhow::ensure!(
        opt.concurrency > 0,
        "--concurrency must be greater than zero"
    );

    let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let cert = CertificateDer::from(cert.cert);
    let provider = provider(opt.x25519_only);

    let default_server_config = server_config(cert.clone(), key.clone_key(), provider.clone())?;
    let selected_server_config = Arc::new(server_config(
        cert.clone(),
        key.clone_key(),
        provider.clone(),
    )?);
    let client_config = client_config(cert, provider)?;

    let server = quinn::Endpoint::server(default_server_config, opt.listen)?;
    let server_addr = server.local_addr()?;
    let server_mode = opt.mode;
    let phase_samples = opt.trace_phases || opt.phase_csv;
    let (phase_tx, mut phase_rx) = if phase_samples {
        let (tx, rx) = mpsc::unbounded_channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let server_task = tokio::spawn(run_server(
        server,
        server_mode,
        selected_server_config,
        opt.trace_phases,
        phase_tx,
    ));

    let client = if opt.fresh_client {
        None
    } else {
        let endpoint =
            quinn::Endpoint::client(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
        endpoint.set_default_client_config(client_config.clone());
        Some(endpoint)
    };

    if opt.warmup > 0 {
        run_clients(
            client.as_ref(),
            client_config.clone(),
            server_addr,
            opt.warmup,
            opt.concurrency,
            false,
        )
        .await?;
        if let Some(phase_rx) = &mut phase_rx {
            drain_phase_samples(phase_rx);
        }
    }

    let timings = run_clients(
        client.as_ref(),
        client_config,
        server_addr,
        opt.samples,
        opt.concurrency,
        opt.trace_phases,
    )
    .await?;
    let summary = Summary::from_durations(&timings);
    let label = if opt.x25519_only {
        format!("quinn012-rustls024/{}/x25519-only", opt.mode.as_str())
    } else {
        format!("quinn012-rustls024/{}", opt.mode.as_str())
    };
    if opt.csv {
        summary.print_csv(&label);
    } else {
        summary.print_human(&label);
    }

    if opt.phase_csv
        && let Some(phase_rx) = &mut phase_rx
    {
        let phases = collect_phase_samples(phase_rx, opt.samples).await;
        print_phase_csv(&label, opt.mode, &phases);
    }

    if opt.trace_phases {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    if let Some(client) = client {
        client.close(0u32.into(), b"done");
    }
    server_task.abort();

    Ok(())
}

async fn run_server(
    endpoint: quinn::Endpoint,
    mode: Mode,
    selected_server_config: Arc<quinn::ServerConfig>,
    trace_phases: bool,
    phase_tx: Option<mpsc::UnboundedSender<ServerPhase>>,
) {
    while let Some(incoming) = endpoint.accept().await {
        let selected_server_config = selected_server_config.clone();
        let phase_tx = phase_tx.clone();
        tokio::spawn(async move {
            if let Ok(connection) = accept_one(
                incoming,
                mode,
                selected_server_config,
                trace_phases,
                phase_tx,
            )
            .await
            {
                connection.close(0u32.into(), b"done");
            }
        });
    }
}

async fn accept_one(
    incoming: quinn::Incoming,
    mode: Mode,
    selected_server_config: Arc<quinn::ServerConfig>,
    trace_phases: bool,
    phase_tx: Option<mpsc::UnboundedSender<ServerPhase>>,
) -> Result<quinn::Connection> {
    match mode {
        Mode::SingleConfig => {
            let start = Instant::now();
            let connection = incoming.await?;
            let done = Instant::now();
            let phase = ServerPhase {
                handshake_total: done - start,
                acceptor: None,
                continue_setup: None,
                continue_handshake: None,
            };
            if trace_phases {
                let total_us = phase.handshake_total.as_micros();
                eprintln!(
                    "server single_config_handshake_us={total_us} server_handshake_total_us={total_us} server_total_us={total_us}"
                );
            }
            if let Some(phase_tx) = phase_tx {
                let _ = phase_tx.send(phase);
            }
            Ok(connection)
        }
        Mode::AcceptorDefault => {
            let start = Instant::now();
            let accepted = incoming.acceptor()?.await?;
            let client_hello_done = Instant::now();
            let connecting = accepted.accept()?;
            let continued = Instant::now();
            let connection = connecting.await?;
            let done = Instant::now();
            let phase = ServerPhase {
                handshake_total: done - start,
                acceptor: Some(client_hello_done - start),
                continue_setup: Some(continued - client_hello_done),
                continue_handshake: Some(done - continued),
            };
            if trace_phases {
                let total_us = phase.handshake_total.as_micros();
                eprintln!(
                    "server acceptor_us={} continue_setup_us={} continue_handshake_us={} server_handshake_total_us={} server_total_us={}",
                    phase.acceptor.unwrap().as_micros(),
                    phase.continue_setup.unwrap().as_micros(),
                    phase.continue_handshake.unwrap().as_micros(),
                    total_us,
                    total_us
                );
            }
            if let Some(phase_tx) = phase_tx {
                let _ = phase_tx.send(phase);
            }
            Ok(connection)
        }
        Mode::AcceptorSelected => {
            let start = Instant::now();
            let accepted = incoming.acceptor()?.await?;
            let client_hello_done = Instant::now();
            let hello = accepted.client_hello();
            anyhow::ensure!(
                hello.server_name().map(|name| name.as_ref()) == Some("localhost"),
                "unexpected SNI"
            );
            let connecting = accepted.accept_with(selected_server_config)?;
            let continued = Instant::now();
            let connection = connecting.await?;
            let done = Instant::now();
            let phase = ServerPhase {
                handshake_total: done - start,
                acceptor: Some(client_hello_done - start),
                continue_setup: Some(continued - client_hello_done),
                continue_handshake: Some(done - continued),
            };
            if trace_phases {
                let total_us = phase.handshake_total.as_micros();
                eprintln!(
                    "server acceptor_us={} continue_setup_us={} continue_handshake_us={} server_handshake_total_us={} server_total_us={}",
                    phase.acceptor.unwrap().as_micros(),
                    phase.continue_setup.unwrap().as_micros(),
                    phase.continue_handshake.unwrap().as_micros(),
                    total_us,
                    total_us
                );
            }
            if let Some(phase_tx) = phase_tx {
                let _ = phase_tx.send(phase);
            }
            Ok(connection)
        }
    }
}

fn drain_phase_samples(phase_rx: &mut mpsc::UnboundedReceiver<ServerPhase>) {
    while phase_rx.try_recv().is_ok() {}
}

async fn collect_phase_samples(
    phase_rx: &mut mpsc::UnboundedReceiver<ServerPhase>,
    samples: usize,
) -> Vec<ServerPhase> {
    let mut phases = Vec::with_capacity(samples);
    while phases.len() < samples {
        match tokio::time::timeout(Duration::from_secs(1), phase_rx.recv()).await {
            Ok(Some(phase)) => phases.push(phase),
            _ => break,
        }
    }
    phases
}

fn print_phase_csv(label: &str, mode: Mode, phases: &[ServerPhase]) {
    if phases.is_empty() {
        eprintln!("no server phase samples were collected");
        return;
    }

    let totals = phases
        .iter()
        .map(|phase| phase.handshake_total)
        .collect::<Vec<_>>();
    Summary::from_durations(&totals).print_csv(&format!("{label}/server-handshake-total"));

    if matches!(mode, Mode::AcceptorDefault | Mode::AcceptorSelected) {
        let acceptor = phases
            .iter()
            .filter_map(|phase| phase.acceptor)
            .collect::<Vec<_>>();
        Summary::from_durations(&acceptor).print_csv(&format!("{label}/server-acceptor-await"));

        let continue_setup = phases
            .iter()
            .filter_map(|phase| phase.continue_setup)
            .collect::<Vec<_>>();
        Summary::from_durations(&continue_setup)
            .print_csv(&format!("{label}/server-continue-setup"));

        let continue_handshake = phases
            .iter()
            .filter_map(|phase| phase.continue_handshake)
            .collect::<Vec<_>>();
        Summary::from_durations(&continue_handshake)
            .print_csv(&format!("{label}/server-continue-handshake"));
    }
}

async fn run_clients(
    endpoint: Option<&quinn::Endpoint>,
    client_config: quinn::ClientConfig,
    server_addr: SocketAddr,
    samples: usize,
    concurrency: usize,
    trace_phases: bool,
) -> Result<Vec<Duration>> {
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut tasks = Vec::with_capacity(samples);

    for _ in 0..samples {
        let permit = semaphore.clone().acquire_owned().await?;
        let endpoint = endpoint.cloned();
        let client_config = client_config.clone();
        tasks.push(tokio::spawn(async move {
            let _permit = permit;
            let fresh_endpoint;
            let fresh = endpoint.is_none();
            let endpoint = match endpoint {
                Some(endpoint) => endpoint,
                None => {
                    fresh_endpoint = quinn::Endpoint::client(SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::LOCALHOST),
                        0,
                    ))?;
                    fresh_endpoint.set_default_client_config(client_config);
                    fresh_endpoint
                }
            };
            let start = Instant::now();
            let connection = endpoint
                .connect(server_addr, "localhost")
                .context("connect setup")?
                .await
                .context("connect handshake")?;
            let elapsed = start.elapsed();
            if trace_phases {
                let total_us = elapsed.as_micros();
                eprintln!("client_handshake_total_us={total_us} client_total_us={total_us}");
            }
            connection.close(0u32.into(), b"done");
            if fresh {
                endpoint.close(0u32.into(), b"done");
            }
            Ok::<_, anyhow::Error>(elapsed)
        }));
    }

    let mut timings = Vec::with_capacity(samples);
    for task in tasks {
        timings.push(task.await??);
    }
    Ok(timings)
}

fn server_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    provider: Arc<CryptoProvider>,
) -> Result<quinn::ServerConfig> {
    let mut crypto = rustls::ServerConfig::builder(provider)
        .with_no_client_auth()
        .with_single_cert(Arc::new(Identity::from_cert_chain(vec![cert])?), key)?;
    crypto.alpn_protocols = vec![ALPN.to_vec().into()];
    crypto.send_tls13_tickets = 0;

    Ok(quinn::ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::try_from(crypto)?,
    )))
}

fn client_config(
    cert: CertificateDer<'static>,
    provider: Arc<CryptoProvider>,
) -> Result<quinn::ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(cert)?;

    let mut crypto = rustls::ClientConfig::builder(provider)
        .with_root_certificates(roots)
        .with_no_client_auth()?;
    crypto.alpn_protocols = vec![ALPN.to_vec().into()];
    crypto.resumption = rustls::client::Resumption::disabled();

    Ok(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(crypto)?,
    )))
}

fn provider(x25519_only: bool) -> Arc<CryptoProvider> {
    let mut provider = rustls_aws_lc_rs::DEFAULT_PROVIDER;
    if x25519_only {
        provider.kx_groups = Cow::Borrowed(X25519_ONLY);
    }
    Arc::new(provider)
}
