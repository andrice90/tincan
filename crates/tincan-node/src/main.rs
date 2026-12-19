//! tincan-node: a headless, always-on Tincan member that hosts servers.
//!
//! A server's owner adds a node with its pairing code (Server menu > Hosting nodes in the
//! app). From then on the node hosts that server whenever it is online: it orders and keeps
//! the history, forwards voice and screen share, publishes the rendezvous record and keeps a
//! copy of every file. While it is offline the members elect a host among themselves as
//! before, and hosting moves back to the node once it returns. See docs/node.md.
//!
//! ```text
//! tincan-node [run]         start the node (default)
//! tincan-node pairing-code  print the pairing code of the node in the data folder
//! tincan-node rotate-token  make a new pairing code (old codes stop working; restart after)
//! tincan-node health        exit 0 if the running node wrote its status recently
//! ```
//!
//! Configuration: environment variables or flags (docs/node.md): `TINCAN_DATA` / `--data`,
//! `TINCAN_NODE_NAME`, `TINCAN_PORT`, `TINCAN_PUBLIC_ADDR`, `TINCAN_RELAY`, `TINCAN_MDNS`,
//! `TINCAN_MAX_SERVERS`, `TINCAN_KEEP_FILES`, `TINCAN_LOG`.

mod config;
mod data;
mod retain;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde::Serialize;
use tincan_core::storage::Storage;
use tincan_files::{AccessPolicy, Files};
use tincan_net::{ConnState, Net, NetConfig, NodeServiceConfig, RelayChoice};
use tincan_store::SqliteStorage;

use crate::config::{Config, Relay};

/// How often `status.json` is rewritten.
const STATUS_EVERY: Duration = Duration::from_secs(30);
/// `health` fails when the status is older than this.
const STATUS_STALE: Duration = Duration::from_secs(120);
/// Longest wait for the clean shutdown (handoff to a member, file store flush).
const SHUTDOWN_BUDGET: Duration = Duration::from_secs(15);

fn main() {
    // iroh-blobs sizes its own runtime from this (see tincan-files `Files::load`).
    if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
        // SAFETY: first statement of main, before any other thread exists.
        unsafe { std::env::set_var("TOKIO_WORKER_THREADS", "2") };
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = match args.first().map(String::as_str) {
        Some(c) if !c.starts_with('-') => (c.to_string(), args[1..].to_vec()),
        _ => ("run".to_string(), args.clone()),
    };
    let code = match run_cmd(&cmd, &rest) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tincan-node: {e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn run_cmd(cmd: &str, args: &[String]) -> Result<i32> {
    match cmd {
        "run" => {
            let cfg = Config::load(args)?;
            init_tracing();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
            rt.block_on(run(cfg))?;
            Ok(0)
        }
        "pairing-code" => {
            let cfg = Config::load(args)?;
            let path = data::path(&cfg.data, data::PAIRING_FILE);
            let code = std::fs::read_to_string(&path).with_context(|| format!("no pairing code yet in {} (start the node first)", path.display()))?;
            println!("{}", code.trim());
            Ok(0)
        }
        "rotate-token" => {
            let cfg = Config::load(args)?;
            data::rotate_token(&cfg.data)?;
            let _ = std::fs::remove_file(data::path(&cfg.data, data::PAIRING_FILE));
            println!("New pairing token made. Restart the node, then run `tincan-node pairing-code` for the new code.");
            println!("Servers already using this node keep it; old pairing codes no longer add it to new servers.");
            Ok(0)
        }
        "health" => {
            let cfg = Config::load(args)?;
            let path = data::path(&cfg.data, data::STATUS_FILE);
            let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok());
            match age {
                Some(a) if a <= STATUS_STALE => Ok(0),
                Some(a) => {
                    eprintln!("status is {} s old", a.as_secs());
                    Ok(1)
                }
                None => {
                    eprintln!("no status file at {}", path.display());
                    Ok(1)
                }
            }
        }
        "help" | "--help" | "-h" => {
            println!("{}", HELP.trim());
            Ok(0)
        }
        "version" | "--version" | "-V" => {
            println!("tincan-node {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        other => {
            eprintln!("unknown command \"{other}\"\n\n{}", HELP.trim());
            Ok(2)
        }
    }
}

const HELP: &str = r#"
tincan-node: always-on hosting for Tin Can servers

Commands:
  run            start the node (default)
  pairing-code   print the pairing code to paste in Tin Can (Server menu > Hosting nodes)
  rotate-token   make a new pairing code; old codes stop working (restart the node after)
  health         exit 0 if the running node is healthy (for Docker HEALTHCHECK)

Settings (flag or environment variable):
  --data DIR            TINCAN_DATA         data folder (default ./tincan-node-data, /data in Docker)
  --name NAME           TINCAN_NODE_NAME    name shown in member lists (default "Hosting node")
  --port PORT           TINCAN_PORT         UDP port (default 11204); forward it for direct connections
  --public-addr ADDRS   TINCAN_PUBLIC_ADDR  public host[:port] list put in the pairing code
  --relay MODE          TINCAN_RELAY        default | disabled | relay URL list
  --mdns BOOL           TINCAN_MDNS         LAN discovery (default true)
  --max-servers N       TINCAN_MAX_SERVERS  most servers to host (default 20)
  --keep-files BOOL     TINCAN_KEEP_FILES   keep copies of attachments and images (default true)
                        TINCAN_LOG          log filter (default info)
"#;

fn init_tracing() {
    let filter = std::env::var("TINCAN_LOG").unwrap_or_else(|_| "info,iroh=warn,iroh_blobs=warn,noq=warn,noq_proto=warn".to_string());
    let ansi = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let _ = tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::new(filter)).with_target(false).with_ansi(ansi).try_init();
}

#[derive(Serialize)]
struct ServerStatus {
    id: String,
    name: String,
    state: &'static str,
    host: Option<String>,
    online: usize,
    hosting_node: bool,
}

#[derive(Serialize)]
struct Status {
    node: String,
    name: String,
    version: &'static str,
    updated_ms: u64,
    servers: Vec<ServerStatus>,
}

fn state_name(s: ConnState) -> &'static str {
    match s {
        ConnState::Connecting => "connecting",
        ConnState::Member => "member",
        ConnState::Hosting => "hosting",
        ConnState::Solo => "solo",
        ConnState::Offline => "offline",
    }
}

fn write_status(cfg: &Config, net: &Net) {
    let me = net.me();
    let servers = net
        .servers_joined()
        .into_iter()
        .map(|s| {
            let info = net.connection(&s);
            let st = net.conv_state(&s);
            ServerStatus {
                id: s.to_hex(),
                name: st.as_ref().map(|x| x.name.clone()).unwrap_or_default(),
                state: state_name(info.state),
                host: info.host.map(|h| h.to_z32()),
                online: net.roster(&s).map(|r| r.online.len()).unwrap_or(0),
                hosting_node: st.is_some_and(|x| x.is_hosting_node(&me)),
            }
        })
        .collect();
    let status = Status { node: me.to_z32(), name: cfg.name.clone(), version: env!("CARGO_PKG_VERSION"), updated_ms: tincan_core::now_ms(), servers };
    match serde_json::to_string_pretty(&status) {
        Ok(json) => {
            if let Err(e) = data::write_text(&cfg.data, data::STATUS_FILE, &json) {
                tracing::warn!(error = %e, "writing status.json failed");
            }
        }
        Err(e) => tracing::warn!(error = %e, "encoding the status failed"),
    }
}

async fn run(cfg: Config) -> Result<()> {
    let _lock = data::lock(&cfg.data)?;
    let identity = data::identity(&cfg.data)?;
    let token = data::token(&cfg.data)?;
    let storage = Arc::new(SqliteStorage::open(data::path(&cfg.data, data::DB_FILE)).context("opening the database")?);
    let relay = match &cfg.relay {
        Relay::Default => RelayChoice::N0Default,
        Relay::Custom(urls) => RelayChoice::Custom(urls.clone()),
        Relay::Disabled => RelayChoice::Disabled,
    };
    let net_cfg = NetConfig {
        relay,
        mdns: cfg.mdns,
        app_version: format!("node-{}", env!("CARGO_PKG_VERSION")),
        allow_hosting: true,
        bind_addr: Some(cfg.bind),
        display_name: cfg.name.clone(),
        avatar: None,
        rendezvous: !matches!(cfg.relay, Relay::Disabled),
        code_dir: None,
        node: Some(NodeServiceConfig { token, max_servers: cfg.max_servers }),
    };
    let endpoint = tincan_net::build_endpoint(&identity, &net_cfg).await.context("starting the network endpoint")?;

    let access = Arc::new(RwLock::new(retain::Access::default()));
    let policy: Arc<dyn AccessPolicy> = Arc::new(retain::Policy(access.clone()));
    let files = Files::load(&data::path(&cfg.data, data::BLOBS_DIR), endpoint.clone(), policy).await.context("opening the file store")?;
    retain::Retain::load_shares(storage.as_ref(), &files, &access);
    let proto = files.protocol();
    let dyn_storage: Arc<dyn Storage> = storage.clone();
    let net = Net::start(endpoint, dyn_storage.clone(), identity.clone(), net_cfg, |b| b.accept(tincan_files::ALPN, proto))
        .await
        .context("starting the network")?;
    net.set_display_name(&cfg.name);

    let retain = retain::Retain::new(net.clone(), files.clone(), dyn_storage, access, cfg.keep_files);
    let worker = tokio::spawn(retain.clone().run());

    // The pairing code needs the endpoint's addresses: give it a moment to learn them.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let code = net.node_ticket(token, &cfg.public).encode();
    data::write_text(&cfg.data, data::PAIRING_FILE, &code)?;
    tracing::info!(node = %identity.user().to_z32(), name = %cfg.name, servers = net.servers_joined().len(), "tincan-node is running");
    println!();
    println!("Pairing code (Tin Can > Server menu > Hosting nodes > Add node):");
    println!("{code}");
    println!();
    if cfg.public.is_empty() {
        tracing::info!("no TINCAN_PUBLIC_ADDR set: members reach this node through hole punching or the relays");
    }

    let mut status = tokio::time::interval(STATUS_EVERY);
    let mut refresh_code = tokio::time::interval(Duration::from_secs(300));
    refresh_code.tick().await;
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            _ = status.tick() => write_status(&cfg, &net),
            _ = refresh_code.tick() => {
                // Addresses can change (a new public IP, a different home relay).
                let code = net.node_ticket(token, &cfg.public).encode();
                let _ = data::write_text(&cfg.data, data::PAIRING_FILE, &code);
            }
        }
    }

    tracing::info!("stopping: handing hosting to a member");
    worker.abort();
    let stop = async {
        net.shutdown().await;
        files.shutdown().await;
    };
    if tokio::time::timeout(SHUTDOWN_BUDGET, stop).await.is_err() {
        tracing::warn!("clean shutdown took too long; exiting");
    }
    let _ = std::fs::remove_file(data::path(&cfg.data, data::STATUS_FILE));
    Ok(())
}

/// Ctrl-C, or SIGTERM (`docker stop`).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
