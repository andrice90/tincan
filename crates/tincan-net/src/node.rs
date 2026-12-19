//! Hosting nodes: the pairing protocol (`tincan/node/1`) on both sides.
//!
//! Node side ([`NodeProto`], registered by `Net::start` when `NetConfig::node` is set): accept
//! one request per connection, check the pairing token, join the invited server and answer.
//! Owner side ([`crate::Net::attach_node`]): make a one-use invite, send it with the token,
//! and on success publish the server's new `HostingNodes` list. See `tincan_core::node`.

use std::sync::Weak;
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::protocol::{AcceptError, ProtocolHandler};
use parking_lot::Mutex;
use serde::de::DeserializeOwned;
use tincan_core::node::{MAX_NODE_FRAME, MAX_NODE_REASON_CHARS, NODE_TOKEN_LEN, NodeReq, NodeResp, encode_node_frame, token_eq};
use tincan_core::wire::sanitize_text;
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::inner::Inner;
use crate::limits::Bucket;
use crate::link::close_conn;

/// What makes this device a hosting node: the pairing token and how many servers it hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeServiceConfig {
    /// Pairing token (in the node's pairing code).
    pub token: [u8; NODE_TOKEN_LEN],
    /// Most servers this node will join.
    pub max_servers: usize,
}

/// Time a dialer gets to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Time the node gives a join before it answers that it failed.
const JOIN_TIMEOUT: Duration = Duration::from_secs(60);
/// Pairing requests handled at once.
const CONCURRENT: usize = 4;
/// Wrong tokens: a burst of this many, then one per `BAD_TOKEN_EVERY` (over everyone).
const BAD_TOKEN_BURST: u32 = 10;
const BAD_TOKEN_EVERY: Duration = Duration::from_secs(5);

/// The node side of the pairing protocol.
#[derive(Debug)]
pub(crate) struct NodeProto {
    pub net: Weak<Inner>,
    pub cfg: NodeServiceConfig,
    pub busy: Semaphore,
    pub bad: Mutex<Bucket>,
}

impl NodeProto {
    pub(crate) fn new(net: Weak<Inner>, cfg: NodeServiceConfig) -> Self {
        Self { net, cfg, busy: Semaphore::new(CONCURRENT), bad: Mutex::new(Bucket::every(BAD_TOKEN_EVERY, BAD_TOKEN_BURST, Instant::now())) }
    }

    async fn handle(&self, req: NodeReq, peer: iroh::EndpointId) -> NodeResp {
        let refused = |s: &str| NodeResp::Refused { reason: s.to_string() };
        let NodeReq::Attach { token, invite } = req;
        if !self.bad.lock().ready(Instant::now()) {
            return refused("Too many attempts. Try again in a minute.");
        }
        if !token_eq(&token, &self.cfg.token) {
            self.bad.lock().take(Instant::now());
            tracing::warn!(peer = %tincan_core::UserId::from_public_key(&peer).short(), "pairing request with a wrong token");
            return refused("Wrong pairing code. Copy it again from the node's log.");
        }
        let Some(inner) = self.net.upgrade() else { return refused("The node is shutting down.") };
        let net = crate::Net::from_inner(inner);
        let invite = match net.resolve_invite(&invite).await {
            Ok(i) => i,
            Err(e) => return refused(&e.to_string()),
        };
        let servers = net.servers_joined();
        if !servers.contains(&invite.server) && servers.len() >= self.cfg.max_servers {
            return refused(&format!("This node already hosts {} servers, its limit.", self.cfg.max_servers));
        }
        match tokio::time::timeout(JOIN_TIMEOUT, net.join_invite(invite)).await {
            Ok(Ok(server)) => {
                tracing::info!(server = %server.short(), by = %tincan_core::UserId::from_public_key(&peer).short(), "paired: now a hosting node of this server");
                NodeResp::Attached { server }
            }
            Ok(Err(e)) => refused(&format!("The node couldn't join: {e}")),
            Err(_) => refused("The node couldn't reach anyone in the server in time."),
        }
    }
}

impl ProtocolHandler for NodeProto {
    async fn accept(&self, conn: Connection) -> Result<(), AcceptError> {
        let Ok(_permit) = self.busy.try_acquire() else {
            close_conn(&conn, tincan_core::CLOSE_REJECTED, "busy");
            return Ok(());
        };
        let peer = conn.remote_id();
        let req = tokio::time::timeout(REQUEST_TIMEOUT, async {
            let (send, mut recv) = conn.accept_bi().await.ok()?;
            let req: NodeReq = read_frame(&mut recv).await?;
            Some((send, req))
        })
        .await;
        let Ok(Some((mut send, req))) = req else {
            close_conn(&conn, tincan_core::CLOSE_REJECTED, "no request");
            return Ok(());
        };
        let resp = self.handle(req, peer).await;
        let resp = match resp {
            NodeResp::Refused { reason } => NodeResp::Refused { reason: sanitize_text(&reason, MAX_NODE_REASON_CHARS) },
            r => r,
        };
        let _ = write_frame(&mut send, &resp).await;
        let _ = send.finish();
        tokio::select! {
            _ = conn.closed() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        close_conn(&conn, tincan_core::CLOSE_NORMAL, "");
        Ok(())
    }
}

/// Read one node frame (`u32` LE length, then postcard), at most `MAX_NODE_FRAME`.
pub(crate) async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Option<T> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len).await.ok()?;
    let len = usize::try_from(u32::from_le_bytes(len)).ok()?;
    if len > MAX_NODE_FRAME {
        return None;
    }
    let mut body = vec![0u8; len];
    recv.read_exact(&mut body).await.ok()?;
    postcard::from_bytes(&body).ok()
}

/// Write one node frame.
pub(crate) async fn write_frame<T: serde::Serialize>(send: &mut SendStream, msg: &T) -> Result<(), String> {
    let bytes = encode_node_frame(msg).map_err(|e| e.to_string())?;
    send.write_all(&bytes).await.map_err(|e| e.to_string())
}
