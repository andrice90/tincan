//! Hosting nodes: pairing, the node taking over hosting, the members' fallback while it is
//! away, and hosting going back to it.

use std::sync::Arc;
use std::time::Duration;

use tincan_core::keys::Identity;
use tincan_core::storage::MemStorage;

use crate::tests::{Node, cfg, cluster, fast, host_of, until, within, wire};
use crate::timing::Timings;
use crate::{Net, NetError, NodeServiceConfig, build_endpoint};

const TOKEN: [u8; 16] = [42; 16];

fn timings() -> Timings {
    Timings { proactive_check: Duration::from_millis(300), node_hold: Duration::from_millis(300), ..fast() }
}

async fn start_node(identity: Identity, storage: Arc<MemStorage>) -> Node {
    let mut c = cfg("node");
    c.node = Some(NodeServiceConfig { token: TOKEN, max_servers: 4 });
    let ep = build_endpoint(&identity, &c).await.expect("endpoint");
    let net = Net::start_with(ep, storage.clone(), identity.clone(), c, |b| b, timings()).await.expect("start");
    Node { net, storage, identity }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_node_hosts_and_members_take_over_while_it_is_away() {
    let a = crate::tests::node("owner", timings()).await;
    let b = crate::tests::node("member", timings()).await;
    let n_id = Identity::generate();
    let n_store = Arc::new(MemStorage::new());
    let n = start_node(n_id.clone(), n_store.clone()).await;
    wire(&[&a, &b, &n]);
    let server = cluster(&a, &[&b]).await;

    let ticket = n.net.node_ticket(TOKEN, &[]);
    let code = ticket.encode();
    let ticket = tincan_core::node::NodeTicket::decode(&code).unwrap();
    within("attach", Duration::from_secs(30), a.net.attach_node(server, &ticket)).await.expect("attach");
    assert!(a.net.conv_state(&server).unwrap().is_hosting_node(&n.net.me()));

    // The node takes over hosting from the owner.
    let nid = n.net.me();
    until("node hosts", Duration::from_secs(20), || host_of(&a, &server) == Some(nid) && host_of(&b, &server) == Some(nid)).await;
    // The members are the node's successors.
    until("succession", Duration::from_secs(10), || n.net.roster(&server).is_some_and(|r| r.succession.len() == 2)).await;

    // The node goes away: a member hosts.
    within("node shutdown", Duration::from_secs(10), n.net.shutdown()).await;
    drop(n);
    until("a member hosts", Duration::from_secs(20), || {
        let h = host_of(&a, &server);
        h.is_some() && h != Some(nid) && h == host_of(&b, &server)
    })
    .await;

    // It comes back: hosting goes back to it.
    let n = start_node(n_id, n_store).await;
    wire(&[&a, &b, &n]);
    until("node hosts again", Duration::from_secs(30), || host_of(&a, &server) == Some(nid) && host_of(&b, &server) == Some(nid)).await;
    for x in [&a, &b, &n] {
        within("shutdown", Duration::from_secs(10), x.net.shutdown()).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pairing_needs_the_token_and_the_owner() {
    let a = crate::tests::node("owner", timings()).await;
    let b = crate::tests::node("member", timings()).await;
    let n = start_node(Identity::generate(), Arc::new(MemStorage::new())).await;
    wire(&[&a, &b, &n]);
    let server = cluster(&a, &[&b]).await;

    let mut bad = n.net.node_ticket(TOKEN, &[]);
    bad.token = [7; 16];
    let r = within("attach", Duration::from_secs(30), a.net.attach_node(server, &bad)).await;
    assert!(matches!(r, Err(NetError::RejectedByPeer(_))), "{r:?}");
    assert!(n.net.servers_joined().is_empty());
    assert!(a.net.conv_state(&server).unwrap().hosting_nodes.is_empty());

    let good = n.net.node_ticket(TOKEN, &[]);
    let r = within("attach by a member", Duration::from_secs(30), b.net.attach_node(server, &good)).await;
    assert!(matches!(r, Err(NetError::Rejected(_))), "{r:?}");
    assert!(n.net.servers_joined().is_empty());

    // Detaching keeps the node a member but no longer a hosting node.
    within("attach", Duration::from_secs(30), a.net.attach_node(server, &good)).await.expect("attach");
    let nid = n.net.me();
    until("node listed", Duration::from_secs(10), || b.net.conv_state(&server).is_some_and(|s| s.is_hosting_node(&nid))).await;
    within("detach", Duration::from_secs(10), a.net.detach_node(server, nid)).await.expect("detach");
    let st = a.net.conv_state(&server).unwrap();
    assert!(!st.is_hosting_node(&nid));
    assert!(st.is_member(&nid));
    for x in [&a, &b, &n] {
        within("shutdown", Duration::from_secs(10), x.net.shutdown()).await;
    }
}

/// A node hosts with no voice engine of its own: it only forwards. Two members in a voice room
/// hear each other through it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn members_hear_each_other_through_a_hosting_node() {
    use std::collections::HashSet;

    use crate::tests_media::{connected, drain_tracks, join_voice, pump_audio, voice_track};

    let a = crate::tests::node("owner", timings()).await;
    let b = crate::tests::node("member", timings()).await;
    let n = start_node(Identity::generate(), Arc::new(MemStorage::new())).await;
    wire(&[&a, &b, &n]);
    let server = cluster(&a, &[&b]).await;
    let ticket = n.net.node_ticket(TOKEN, &[]);
    within("attach", Duration::from_secs(30), a.net.attach_node(server, &ticket)).await.expect("attach");
    let nid = n.net.me();
    until("node hosts", Duration::from_secs(20), || host_of(&a, &server) == Some(nid) && host_of(&b, &server) == Some(nid)).await;

    let lounge = crate::tests::voice_channel(&a, &server);
    let mut sa = join_voice(&a, server, lounge).await;
    let mut sb = join_voice(&b, server, lounge).await;
    connected(&[&a, &b]).await;
    assert!(n.net.voice_info().is_none(), "the node is not in the room");
    let (ta, tb) = (voice_track(&a), voice_track(&b));
    let pumps = [pump_audio(sa.audio_out.clone()), pump_audio(sb.audio_out.clone())];
    let (mut heard_a, mut heard_b) = (HashSet::new(), HashSet::new());
    until("audio through the node", Duration::from_secs(10), || {
        heard_a.extend(drain_tracks(&mut sa.audio_in));
        heard_b.extend(drain_tracks(&mut sb.audio_in));
        heard_a.contains(&tb) && heard_b.contains(&ta)
    })
    .await;
    assert_eq!(host_of(&a, &server), Some(nid), "still hosted by the node");
    for p in pumps {
        p.abort();
    }
    for x in [&a, &b, &n] {
        within("shutdown", Duration::from_secs(10), x.net.shutdown()).await;
    }
}
