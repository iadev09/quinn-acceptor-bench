use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use bench_common::Summary;
use clap::Parser;
use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    rustls::{
        RootCertStore,
        pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
    },
};
use tokio::sync::{Semaphore, mpsc};

const ALPN: &[u8] = b"quinn-acceptor-bench";

#[derive(Debug, Parser)]
struct Opt {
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

    let server_config = server_config(cert.clone(), key.clone_key())?;
    let client_config = client_config(cert)?;

    let server = quinn::Endpoint::server(server_config, opt.listen)?;
    let server_addr = server.local_addr()?;
    let phase_samples = opt.trace_phases || opt.phase_csv;
    let (phase_tx, mut phase_rx) = if phase_samples {
        let (tx, rx) = mpsc::unbounded_channel();
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let server_task = tokio::spawn(run_server(server, opt.trace_phases, phase_tx));

    let mut client = quinn::Endpoint::client(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;
    client.set_default_client_config(client_config);

    if opt.warmup > 0 {
        run_clients(&client, server_addr, opt.warmup, opt.concurrency, false).await?;
        if let Some(phase_rx) = &mut phase_rx {
            drain_phase_samples(phase_rx);
        }
    }

    let timings = run_clients(
        &client,
        server_addr,
        opt.samples,
        opt.concurrency,
        opt.trace_phases,
    )
    .await?;
    let summary = Summary::from_durations(&timings);
    let label = "quinn011-rustls023/single-config";
    if opt.csv {
        summary.print_csv(label);
    } else {
        summary.print_human(label);
    }

    if opt.phase_csv
        && let Some(phase_rx) = &mut phase_rx
    {
        let phases = collect_phase_samples(phase_rx, opt.samples).await;
        if phases.is_empty() {
            eprintln!("no server phase samples were collected");
        } else {
            Summary::from_durations(&phases)
                .print_csv("quinn011-rustls023/single-config/server-handshake-total");
        }
    }

    client.close(0u32.into(), b"done");
    server_task.abort();

    Ok(())
}

async fn run_server(
    endpoint: quinn::Endpoint,
    trace_phases: bool,
    phase_tx: Option<mpsc::UnboundedSender<Duration>>,
) {
    while let Some(incoming) = endpoint.accept().await {
        let phase_tx = phase_tx.clone();
        tokio::spawn(async move {
            let start = Instant::now();
            if let Ok(connection) = incoming.await {
                let elapsed = start.elapsed();
                if trace_phases {
                    let total_us = elapsed.as_micros();
                    eprintln!(
                        "server single_config_handshake_us={total_us} server_handshake_total_us={total_us} server_total_us={total_us}"
                    );
                }
                if let Some(phase_tx) = phase_tx {
                    let _ = phase_tx.send(elapsed);
                }
                connection.close(0u32.into(), b"done");
            }
        });
    }
}

fn drain_phase_samples(phase_rx: &mut mpsc::UnboundedReceiver<Duration>) {
    while phase_rx.try_recv().is_ok() {}
}

async fn collect_phase_samples(
    phase_rx: &mut mpsc::UnboundedReceiver<Duration>,
    samples: usize,
) -> Vec<Duration> {
    let mut phases = Vec::with_capacity(samples);
    while phases.len() < samples {
        match tokio::time::timeout(Duration::from_secs(1), phase_rx.recv()).await {
            Ok(Some(phase)) => phases.push(phase),
            _ => break,
        }
    }
    phases
}

async fn run_clients(
    endpoint: &quinn::Endpoint,
    server_addr: SocketAddr,
    samples: usize,
    concurrency: usize,
    trace_phases: bool,
) -> Result<Vec<Duration>> {
    let semaphore = Arc::new(Semaphore::new(concurrency));
    let mut tasks = Vec::with_capacity(samples);

    for _ in 0..samples {
        let permit = semaphore.clone().acquire_owned().await?;
        let endpoint = endpoint.clone();
        tasks.push(tokio::spawn(async move {
            let _permit = permit;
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
) -> Result<quinn::ServerConfig> {
    let mut crypto = quinn::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)?;
    crypto.alpn_protocols = vec![ALPN.to_vec()];
    crypto.send_tls13_tickets = 0;

    Ok(quinn::ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::try_from(crypto)?,
    )))
}

fn client_config(cert: CertificateDer<'static>) -> Result<quinn::ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(cert)?;

    let mut crypto = quinn::rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    crypto.alpn_protocols = vec![ALPN.to_vec()];
    crypto.resumption = quinn::rustls::client::Resumption::disabled();

    Ok(quinn::ClientConfig::new(Arc::new(
        QuicClientConfig::try_from(crypto)?,
    )))
}
