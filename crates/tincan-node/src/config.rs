//! Node configuration from environment variables (Docker) and command-line flags.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

/// Default UDP port. Forward it (UDP) to the node for direct connections; without it members
/// still reach the node through the relays.
pub const DEFAULT_PORT: u16 = 11204;
/// Default display name of the node in member lists.
pub const DEFAULT_NAME: &str = "Hosting node";
/// Default number of servers one node will host.
pub const DEFAULT_MAX_SERVERS: usize = 20;

/// Which relays the node uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Relay {
    /// n0's public relays (the desktop app's default).
    Default,
    /// Custom relay URLs (for example a self-hosted `iroh-relay`).
    Custom(Vec<String>),
    /// No relays: direct connections only (LAN setups).
    Disabled,
}

/// Everything the node reads at start.
#[derive(Clone, Debug)]
pub struct Config {
    /// Data folder (identity, database, files, pairing token).
    pub data: PathBuf,
    /// Display name.
    pub name: String,
    /// UDP address the endpoint binds.
    pub bind: SocketAddr,
    /// Public addresses to put in the pairing code (a port forward or public IP).
    pub public: Vec<SocketAddr>,
    /// Relays.
    pub relay: Relay,
    /// LAN discovery.
    pub mdns: bool,
    /// Most servers this node joins.
    pub max_servers: usize,
    /// Keep copies of attachments, avatars and server icons so members can fetch them while
    /// their uploaders are offline.
    pub keep_files: bool,
}

/// A value from `--flag value` or the environment variable.
fn get(args: &[String], flag: &str, env: &str) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == flag) {
        return args.get(i + 1).cloned();
    }
    let prefix = format!("{flag}=");
    if let Some(v) = args.iter().find_map(|a| a.strip_prefix(&prefix)) {
        return Some(v.to_string());
    }
    std::env::var(env).ok().filter(|v| !v.trim().is_empty())
}

fn parse_bool(v: &str) -> Result<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => bail!("expected true or false, got \"{other}\""),
    }
}

/// Resolve `host:port` entries (comma separated); a bare host gets `port`.
fn parse_public(v: &str, port: u16) -> Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    for part in v.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let with_port = if part.parse::<IpAddr>().is_ok() || !part.contains(':') { format!("{part}:{port}") } else { part.to_string() };
        let with_port = match part.parse::<std::net::Ipv6Addr>() {
            Ok(v6) => SocketAddr::new(IpAddr::V6(v6), port).to_string(),
            Err(_) => with_port,
        };
        let addrs = with_port.to_socket_addrs().with_context(|| format!("TINCAN_PUBLIC_ADDR: can't resolve \"{part}\""))?;
        for a in addrs {
            if !out.contains(&a) {
                out.push(a);
            }
        }
    }
    Ok(out)
}

impl Config {
    /// Read flags (`args`, without the program name and subcommand) and the environment.
    pub fn load(args: &[String]) -> Result<Config> {
        let data = get(args, "--data", "TINCAN_DATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("tincan-node-data"));
        let name = get(args, "--name", "TINCAN_NODE_NAME").unwrap_or_else(|| DEFAULT_NAME.to_string());
        let name = name.trim().to_string();
        if name.is_empty() || name.chars().count() > tincan_core::state::MAX_NAME_CHARS || name.chars().any(char::is_control) {
            bail!("TINCAN_NODE_NAME must be 1 to {} characters without control characters", tincan_core::state::MAX_NAME_CHARS);
        }
        let port = match get(args, "--port", "TINCAN_PORT") {
            Some(p) => p.trim().parse::<u16>().context("TINCAN_PORT must be a port number")?,
            None => DEFAULT_PORT,
        };
        let bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port);
        let public = match get(args, "--public-addr", "TINCAN_PUBLIC_ADDR") {
            Some(v) => parse_public(&v, port)?,
            None => Vec::new(),
        };
        let relay = match get(args, "--relay", "TINCAN_RELAY") {
            None => Relay::Default,
            Some(v) if v.trim().eq_ignore_ascii_case("default") => Relay::Default,
            Some(v) if v.trim().eq_ignore_ascii_case("disabled") || v.trim().eq_ignore_ascii_case("off") => Relay::Disabled,
            Some(v) => Relay::Custom(v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()),
        };
        let mdns = match get(args, "--mdns", "TINCAN_MDNS") {
            Some(v) => parse_bool(&v).context("TINCAN_MDNS")?,
            None => true,
        };
        let max_servers = match get(args, "--max-servers", "TINCAN_MAX_SERVERS") {
            Some(v) => v.trim().parse::<usize>().context("TINCAN_MAX_SERVERS must be a number")?,
            None => DEFAULT_MAX_SERVERS,
        };
        let keep_files = match get(args, "--keep-files", "TINCAN_KEEP_FILES") {
            Some(v) => parse_bool(&v).context("TINCAN_KEEP_FILES")?,
            None => true,
        };
        Ok(Config { data, name, bind, public, relay, mdns, max_servers, keep_files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_and_defaults() {
        let args: Vec<String> = ["--data", "/x", "--port=4000", "--public-addr", "203.0.113.7", "--relay", "disabled", "--keep-files", "no"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let c = Config::load(&args).unwrap();
        assert_eq!(c.data, PathBuf::from("/x"));
        assert_eq!(c.bind.port(), 4000);
        assert_eq!(c.public, vec!["203.0.113.7:4000".parse().unwrap()]);
        assert_eq!(c.relay, Relay::Disabled);
        assert!(!c.keep_files);
        assert_eq!(c.max_servers, DEFAULT_MAX_SERVERS);
    }

    #[test]
    fn public_addresses_keep_their_port() {
        assert_eq!(parse_public("198.51.100.1:9000, 198.51.100.2", 11204).unwrap(), vec![
            "198.51.100.1:9000".parse().unwrap(),
            "198.51.100.2:11204".parse().unwrap()
        ]);
        assert_eq!(parse_public("2001:db8::1", 11204).unwrap(), vec!["[2001:db8::1]:11204".parse().unwrap()]);
    }

    #[test]
    fn bools() {
        assert!(parse_bool("On").unwrap());
        assert!(!parse_bool("0").unwrap());
        assert!(parse_bool("maybe").is_err());
    }
}
