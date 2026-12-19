//! The real `tincan-node` binary on loopback (no relays): an owner pairs it with a server,
//! the node takes over hosting and keeps a copy of an attachment, the owner goes offline, and
//! a new member joins through the node and downloads the attachment from it.
//!
//! Uses the production timings, so it takes about a minute.
//!
//! `running_node_hosts_and_serves_files` (ignored) does the same against a node that is
//! already running, for example the Docker image (with `TINCAN_RELAY=disabled`):
//! `TINCAN_NODE_CODE=$(docker exec tincan-node tincan-node pairing-code) cargo test -p tincan-node --test end_to_end -- --ignored`

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tincan_core::event::{Attachment, Body, ChannelKind};
use tincan_core::keys::Identity;
use tincan_core::node::NodeTicket;
use tincan_core::storage::MemStorage;
use tincan_core::{ServerId, UserId};
use tincan_files::{BlobKind, Files};
use tincan_net::{ConnState, Net, NetConfig, RelayChoice};

struct NodeProc(Child);

impl Drop for NodeProc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_udp_port() -> u16 {
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    s.local_addr().unwrap().port()
}

fn spawn_node(data: &Path, port: u16) -> NodeProc {
    let child = Command::new(env!("CARGO_BIN_EXE_tincan-node"))
        .env("TINCAN_DATA", data)
        .env("TINCAN_PORT", port.to_string())
        .env("TINCAN_PUBLIC_ADDR", format!("127.0.0.1:{port}"))
        .env("TINCAN_RELAY", "disabled")
        .env("TINCAN_MDNS", "false")
        .env("TINCAN_NODE_NAME", "Test node")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn tincan-node");
    NodeProc(child)
}

async fn until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

struct Peer {
    net: Net,
    files: Files,
}

async fn peer(name: &str, blobs: &Path, bind: IpAddr) -> Peer {
    let identity = Identity::generate();
    let cfg = NetConfig {
        relay: RelayChoice::Disabled,
        mdns: false,
        bind_addr: Some(SocketAddr::new(bind, 0)),
        display_name: name.to_string(),
        rendezvous: false,
        ..NetConfig::default()
    };
    let ep = tincan_net::build_endpoint(&identity, &cfg).await.unwrap();
    let files = Files::load(blobs, ep.clone(), Arc::new(|_: &UserId| true)).await.unwrap();
    let proto = files.protocol();
    let net = Net::start(ep, Arc::new(MemStorage::new()), identity, cfg, |b| b.accept(tincan_files::ALPN, proto)).await.unwrap();
    Peer { net, files }
}

fn host_of(net: &Net, server: &ServerId) -> Option<UserId> {
    let c = net.connection(server);
    matches!(c.state, ConnState::Member | ConnState::Hosting | ConnState::Solo).then_some(c.host).flatten()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn node_hosts_and_serves_files_while_the_owner_is_offline() {
    let dir = tempfile::tempdir().unwrap();
    let port = free_udp_port();
    let _node = spawn_node(&dir.path().join("node"), port);
    let code_path = dir.path().join("node").join("pairing-code.txt");
    until("pairing code", Duration::from_secs(30), || code_path.exists()).await;
    let ticket = NodeTicket::decode(&std::fs::read_to_string(&code_path).unwrap()).unwrap();
    scenario(dir.path(), ticket, IpAddr::V4(Ipv4Addr::LOCALHOST)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a running node: set TINCAN_NODE_CODE to its pairing code"]
async fn running_node_hosts_and_serves_files() {
    let code = std::env::var("TINCAN_NODE_CODE").expect("TINCAN_NODE_CODE");
    let ticket = NodeTicket::decode(&code).expect("a pairing code");
    let dir = tempfile::tempdir().unwrap();
    scenario(dir.path(), ticket, IpAddr::V4(Ipv4Addr::UNSPECIFIED)).await;
}

async fn scenario(dir: &Path, ticket: NodeTicket, bind: IpAddr) {
    let node_id = ticket.node;

    // The owner makes a server and pairs the node with it.
    let owner = peer("Owner", &dir.join("owner-blobs"), bind).await;
    let server = owner.net.create_server("Node test").await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), owner.net.attach_node(server, &ticket)).await.expect("attach in time").expect("attach");
    assert!(owner.net.conv_state(&server).unwrap().is_hosting_node(&node_id));

    // The node takes over hosting (production timings: proactive check every 30 s).
    until("the node hosts", Duration::from_secs(120), || host_of(&owner.net, &server) == Some(node_id)).await;

    // The owner posts a file; the node keeps a copy.
    let text_channel = owner.net.conv_state(&server).unwrap().sorted_channels().iter().find(|c| c.kind == ChannelKind::Text).unwrap().id;
    let payload = Bytes::from(vec![7u8; 300_000]);
    let imported = owner.files.import_bytes(payload.clone(), BlobKind::Attachment).await.unwrap();
    let att = Attachment { hash: imported.hash, size: imported.size, name: "data.bin".into(), mime: "application/octet-stream".into() };
    owner.net.publish(server, Body::Message { channel: text_channel, text: "a file".into(), attachments: vec![att] }).await.unwrap();
    let invite = owner.net.create_invite(server).await.unwrap();
    let mut holders = Vec::new();
    for _ in 0..60 {
        holders = owner.net.who_has(&server, imported.hash).await;
        if holders.iter().any(|(u, _)| *u == node_id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(holders.iter().any(|(u, _)| *u == node_id), "the node never announced the file: {holders:?}");

    // The owner goes offline. The node keeps hosting.
    owner.net.shutdown().await;
    owner.files.shutdown().await;
    drop(owner);

    // A new member joins through the node and gets the file from it.
    let member = peer("Member", &dir.join("member-blobs"), bind).await;
    let joined = tokio::time::timeout(Duration::from_secs(60), member.net.join(&invite)).await.expect("join in time").expect("join");
    assert_eq!(joined, server);
    until("member connected to the node", Duration::from_secs(30), || host_of(&member.net, &server) == Some(node_id)).await;
    until("history synced", Duration::from_secs(30), || {
        member.net.conv_state(&server).is_some_and(|s| s.message_authors.len() == 1)
    })
    .await;
    let mut holders = Vec::new();
    for _ in 0..60 {
        holders = member.net.who_has(&server, imported.hash).await;
        if !holders.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert!(holders.iter().any(|(u, _)| *u == node_id), "holders: {holders:?}");
    member.files.download(imported.hash, BlobKind::Attachment, holders);
    until("downloaded from the node", Duration::from_secs(30), || member.files.is_complete(&imported.hash)).await;
    let got = member.files.read_to_bytes(imported.hash, 1_000_000).await.unwrap();
    assert_eq!(got, payload);
    member.net.shutdown().await;
    member.files.shutdown().await;
}
