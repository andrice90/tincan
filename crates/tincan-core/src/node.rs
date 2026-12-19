//! Hosting nodes: always-on, self-hosted members (`tincan-node`, usually in Docker) that a
//! server's owner adds as persistent hosting.
//!
//! A node is an ordinary member with its own identity. What makes it a node is the owner's
//! `Body::HostingNodes` event listing it: listed nodes that are current members outrank every
//! other member in host election (`election::NODE_BONUS`), so a node hosts whenever it is
//! online, and the members' peer-to-peer election takes over while it is not.
//!
//! Adding a node takes one paste. The node prints a pairing code
//! (`"tincan1n"` + base32 of [`NodeTicket`]): its id, a random token and its addresses. The
//! owner's app dials the node on [`ALPN_NODE`], sends [`NodeReq::Attach`] with the token and
//! a fresh one-use invite, the node joins through the normal join path and answers
//! [`NodeResp::Attached`], and the owner publishes the new `HostingNodes` list. The token is
//! what stops strangers from making the node host their servers: without it the node refuses.
//!
//! Framing on the node stream: `u32 little-endian length || postcard(msg)`, one request and
//! one response, each at most [`MAX_NODE_FRAME`] bytes.

use serde::{Deserialize, Serialize};

use crate::wire::AddrHint;
use crate::{CoreError, PROTOCOL_VERSION, Result, ServerId, UserId};

/// ALPN of the pairing protocol a node accepts.
pub const ALPN_NODE: &[u8] = b"tincan/node/1";
/// Prefix of node pairing codes.
pub const NODE_PREFIX: &str = "tincan1n";
/// Largest request or response frame on the node stream.
pub const MAX_NODE_FRAME: usize = 64 * 1024;
/// Length of the pairing token.
pub const NODE_TOKEN_LEN: usize = 16;
/// Longest accepted pairing code (characters, whitespace excluded).
pub const MAX_NODE_CODE_CHARS: usize = 2048;
/// Longest refusal text a node sends.
pub const MAX_NODE_REASON_CHARS: usize = 200;

/// What a node prints for its admin: everything an owner's app needs to reach and pair it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeTicket {
    /// `PROTOCOL_VERSION`.
    pub v: u8,
    /// The node's user id.
    pub node: UserId,
    /// The pairing secret (random, kept in the node's data folder).
    pub token: [u8; NODE_TOKEN_LEN],
    /// Where to reach the node (its relay and any public addresses it was told about).
    pub addr: AddrHint,
}

impl NodeTicket {
    /// The pairing code: "tincan1n" + lowercase base32.
    pub fn encode(&self) -> String {
        let bytes = postcard::to_stdvec(self).unwrap_or_default();
        format!("{NODE_PREFIX}{}", data_encoding::BASE32_NOPAD.encode(&bytes).to_ascii_lowercase())
    }

    /// Parse a pairing code (case and whitespace are ignored).
    pub fn decode(s: &str) -> Result<Self> {
        let bad = |why: &str| CoreError::Other(why.to_string());
        let t = s.trim();
        let head = t.get(..NODE_PREFIX.len()).ok_or_else(|| bad("not a node pairing code"))?;
        if !head.eq_ignore_ascii_case(NODE_PREFIX) {
            return Err(bad("not a node pairing code"));
        }
        let code: String = t[NODE_PREFIX.len()..].chars().filter(|c| !c.is_whitespace()).collect();
        if code.is_empty() || code.len() > MAX_NODE_CODE_CHARS {
            return Err(bad("not a node pairing code"));
        }
        let bytes = data_encoding::BASE32_NOPAD_NOCASE.decode(code.as_bytes()).map_err(|_| bad("the node pairing code is damaged"))?;
        let (ticket, rest) = postcard::take_from_bytes::<NodeTicket>(&bytes).map_err(|_| bad("the node pairing code is damaged"))?;
        if !rest.is_empty() {
            return Err(bad("the node pairing code is damaged"));
        }
        if ticket.v != PROTOCOL_VERSION {
            return Err(bad("this node runs a different Tincan version"));
        }
        Ok(NodeTicket { addr: ticket.addr.bounded(), ..ticket })
    }
}

/// Owner app -> node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeReq {
    /// Join the server of `invite` (a full `tincan1...` invite) and host it.
    Attach {
        /// The node's pairing token.
        token: [u8; NODE_TOKEN_LEN],
        /// A full invite to the server.
        invite: String,
    },
}

/// Node -> owner app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeResp {
    /// The node is a member of `server` now.
    Attached {
        /// The server joined.
        server: ServerId,
    },
    /// The node refused or could not join (at most `MAX_NODE_REASON_CHARS`).
    Refused {
        /// Why, for the owner.
        reason: String,
    },
}

/// Compare two tokens in constant time.
pub fn token_eq(a: &[u8; NODE_TOKEN_LEN], b: &[u8; NODE_TOKEN_LEN]) -> bool {
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Frame `msg` for the node stream.
pub fn encode_node_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let body = postcard::to_stdvec(msg)?;
    if body.len() > MAX_NODE_FRAME {
        return Err(CoreError::Other("node frame too large".into()));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket() -> NodeTicket {
        NodeTicket {
            v: PROTOCOL_VERSION,
            node: UserId([7; 32]),
            token: [9; NODE_TOKEN_LEN],
            addr: AddrHint { relay: Some("https://relay.example/".into()), direct: vec!["203.0.113.5:11204".parse().unwrap()] },
        }
    }

    #[test]
    fn tickets_round_trip() {
        let t = ticket();
        let code = t.encode();
        assert!(code.starts_with(NODE_PREFIX));
        assert_eq!(NodeTicket::decode(&code).unwrap(), t);
        assert_eq!(NodeTicket::decode(&format!("  {}\n", code.to_ascii_uppercase())).unwrap(), t);
    }

    #[test]
    fn other_codes_are_not_tickets() {
        assert!(NodeTicket::decode("tincan1uabc").is_err());
        assert!(NodeTicket::decode("tincan1aaaa").is_err());
        assert!(NodeTicket::decode("tincan1n").is_err());
        assert!(NodeTicket::decode("tincan1n!!!").is_err());
        let mut code = ticket().encode();
        code.push_str("aa");
        assert!(NodeTicket::decode(&code).is_err());
    }

    #[test]
    fn tokens_compare() {
        assert!(token_eq(&[1; 16], &[1; 16]));
        let mut b = [1; 16];
        b[15] = 2;
        assert!(!token_eq(&[1; 16], &b));
    }

    #[test]
    fn frames_carry_requests() {
        let req = NodeReq::Attach { token: [3; 16], invite: "tincan1abc".into() };
        let f = encode_node_frame(&req).unwrap();
        let len = u32::from_le_bytes(f[..4].try_into().unwrap()) as usize;
        assert_eq!(len, f.len() - 4);
        assert_eq!(postcard::from_bytes::<NodeReq>(&f[4..]).unwrap(), req);
    }
}
