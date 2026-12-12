use std::path::{Path, PathBuf};
use std::time::Duration;

use alloy::primitives::{Address, U256};
use alloy::signers::local::PrivateKeySigner;

use anyhow::Result;
use clap::parser::ValueSource;
use clap::{CommandFactory, FromArgMatches, Parser};
use libp2p::Multiaddr;
use tracing::info;

#[derive(Parser)]
#[command(about = "Outis relay node")]
struct Args {
    /// Addresses to listen on. With --home and none given, a port picked at
    /// random on first run and kept in the data dir: TCP and QUIC on it,
    /// WebSocket and WebRTC on the next one.
    #[arg(long, default_values = ["/ip4/0.0.0.0/tcp/4001", "/ip4/0.0.0.0/udp/4001/quic-v1", "/ip4/0.0.0.0/tcp/4002/ws", "/ip4/0.0.0.0/udp/4003/webrtc-direct"])]
    listen: Vec<Multiaddr>,

    /// Publicly reachable addresses to announce. Without any, every concrete
    /// listen address is announced — right for local development, wrong
    /// behind NAT or inside a container.
    #[arg(long)]
    external: Vec<Multiaddr>,

    /// A relay at home, behind a router: maps its ports by UPnP, checks what
    /// is reachable from outside, and takes a reservation on the --peer
    /// relays so it can be reached through them when nothing else works.
    #[arg(long, env = "OUTIS_HOME", conflicts_with = "external")]
    home: bool,

    /// Where the relay's ed25519 identity lives. Created on first run.
    #[arg(long, default_value = "relay.key")]
    key_file: PathBuf,

    /// Inbox records and mailboxes.
    #[arg(long, default_value = "relay-data")]
    data_dir: PathBuf,

    /// Relays to join the directory network through; the rest are learned
    /// from them. `/p2p/<id>` is optional.
    #[arg(long = "peer")]
    peers: Vec<Multiaddr>,

    /// Sonic JSON-RPC endpoint. With it (and --contract) mailboxes are paid:
    /// the relay lists itself in the registry and takes mail only from
    /// senders with credit. Without it, mail is stored for free.
    #[arg(long, env = "OUTIS_CHAIN_RPC", requires = "contract")]
    chain_rpc: Option<String>,

    /// Address of the Outis contract.
    #[arg(long, env = "OUTIS_CONTRACT")]
    contract: Option<Address>,

    /// The operator account that lists the relay and is paid: a hex private
    /// key in this file, created on first run. Fund it for gas.
    #[arg(long, default_value = "operator.key")]
    operator_key_file: PathBuf,

    /// The operator key itself, hex, instead of the file. For containers and
    /// local chains.
    #[arg(long, env = "OUTIS_OPERATOR_KEY", hide_env_values = true)]
    operator_key: Option<PrivateKeySigner>,

    /// Wei per message left in a mailbox.
    #[arg(long, env = "OUTIS_PRICE", default_value_t = U256::ZERO)]
    price: U256,

    /// Seconds between charges.
    #[arg(long, env = "OUTIS_CHARGE_EVERY", default_value_t = 600)]
    charge_every: u64,

    /// The certificate chain (PEM) for `/tls/ws` listeners, e.g. Let's
    /// Encrypt's fullchain.pem: what browsers on an https page dial.
    #[arg(long, env = "OUTIS_TLS_CERT", requires = "tls_key")]
    tls_cert: Option<PathBuf>,

    /// Its private key (PEM), e.g. Let's Encrypt's privkey.pem.
    #[arg(long, env = "OUTIS_TLS_KEY", requires = "tls_cert")]
    tls_key: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let matches = Args::command().get_matches();
    let mut args = Args::from_arg_matches(&matches)?;
    if args.home && matches.value_source("listen") == Some(ValueSource::DefaultValue) {
        std::fs::create_dir_all(&args.data_dir)?;
        let port = home_port(&args.data_dir.join("port"))?;
        args.listen = [
            format!("/ip4/0.0.0.0/tcp/{port}"),
            format!("/ip4/0.0.0.0/udp/{port}/quic-v1"),
            format!("/ip4/0.0.0.0/tcp/{}/ws", port + 1),
            format!("/ip4/0.0.0.0/udp/{}/webrtc-direct", port + 1),
        ]
        .iter()
        .map(|a| a.parse())
        .collect::<Result<_, _>>()?;
    }
    let chain = match (args.chain_rpc, args.contract) {
        (Some(rpc), Some(contract)) => Some(outis_relay::ChainConfig {
            rpc,
            contract,
            key: match args.operator_key {
                Some(key) => key,
                None => load_or_create_operator(&args.operator_key_file)?,
            },
            price: args.price,
            charge_every: Duration::from_secs(args.charge_every),
        }),
        _ => None,
    };
    let relay = outis_relay::spawn(outis_relay::Config {
        keypair: outis_core::load_or_create_keypair(&args.key_file)?,
        listen: args.listen,
        external: args.external,
        data_dir: args.data_dir,
        peers: args.peers,
        home: args.home,
        tls: match (&args.tls_cert, &args.tls_key) {
            (Some(cert), Some(key)) => Some(load_tls(cert, key)?),
            _ => None,
        },
        chain,
    })
    .await?;
    for addr in relay.addrs() {
        println!("{addr}");
    }

    tokio::select! {
        result = relay.join() => result,
        _ = tokio::signal::ctrl_c() => {
            info!("shutting down");
            Ok(())
        }
    }
}

/// The port a home relay listens on: picked once, so its listing in the
/// registry does not change, and costs a transaction, on every restart.
fn home_port(path: &Path) -> Result<u16> {
    match std::fs::read_to_string(path) {
        Ok(port) => Ok(port.trim().parse()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Whatever free port the system hands out.
            let port = std::net::TcpListener::bind("0.0.0.0:0")?.local_addr()?.port();
            std::fs::write(path, port.to_string())?;
            info!(port, "picked a port");
            Ok(port)
        }
        Err(e) => Err(e.into()),
    }
}

fn load_or_create_operator(path: &Path) -> Result<PrivateKeySigner> {
    let key = match std::fs::read_to_string(path) {
        Ok(hex) => hex.trim().parse()?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = PrivateKeySigner::random();
            std::fs::write(path, alloy::hex::encode(key.to_bytes()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
            }
            key
        }
        Err(e) => return Err(e.into()),
    };
    info!(operator = %key.address(), "operator account");
    Ok(key)
}

/// A server certificate for `/tls/ws`, from PEM files.
fn load_tls(cert: &Path, key: &Path) -> Result<libp2p::websocket::tls::Config> {
    use anyhow::Context;
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};

    let certs = CertificateDer::pem_file_iter(cert)
        .with_context(|| format!("reading {}", cert.display()))?
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("{} is not a PEM certificate chain", cert.display()))?;
    let key = PrivateKeyDer::from_pem_file(key)
        .with_context(|| format!("{} is not a PEM private key", key.display()))?;
    libp2p::websocket::tls::Config::new(
        libp2p::websocket::tls::PrivateKey::new(key.secret_der().to_vec()),
        certs.into_iter().map(|c| libp2p::websocket::tls::Certificate::new(c.to_vec())),
    )
    .map_err(|e| anyhow::anyhow!("invalid TLS material: {e}"))
}
