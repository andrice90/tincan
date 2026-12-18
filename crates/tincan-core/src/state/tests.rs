use std::collections::HashMap;

use rand::SeedableRng;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;

use super::*;
use crate::BlobHash;
use crate::event::SignedEvent;
use crate::hlc::hlc_from_ms;
use crate::keys::{Identity, Sig64};

/// Wall clock used by every test (ms).
const NOW: u64 = 1_800_000_000_000;
/// Events are timestamped from an hour before NOW.
const T0: u64 = NOW - 3_600_000;
const NEVER: u64 = u64::MAX;

fn raw(id: &Identity, server: ConvId, seq: u64, hlc: u64, body: Body) -> StoredEvent {
    let ev = Event { v: PROTOCOL_VERSION, server, author: id.user(), seq, hlc, body };
    StoredEvent::from_signed(SignedEvent::sign(id, &ev).unwrap()).unwrap()
}

fn text(channel: ChannelId, t: &str) -> Body { Body::Message { channel, text: t.into(), attachments: vec![] } }

fn att(n: &str) -> Attachment { Attachment { hash: BlobHash([5; 32]), size: 10, name: n.into(), mime: "image/png".into() } }

fn named(n: &str) -> Body { Body::Profile { name: n.into() } }

fn img(i: u8) -> ImageRef { ImageRef { hash: BlobHash([i; 32]), size: 2000, mime: "image/webp".into() } }

// ------------------------------------------------------------------ avatars and icons

#[test]
fn profile_images_follow_the_latest_and_can_be_cleared() {
    let mut fx = Fx::new();
    let m = fx.member("m");
    let e = fx.peek(&m, Body::ProfileImage { image: Some(img(1)) });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Members));
    fx.seqs.insert(m.user(), e.event.seq);
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(1)));
    fx.ok(&m, Body::ProfileImage { image: Some(img(2)) });
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(2)));
    fx.ok(&m, Body::ProfileImage { image: None });
    assert_eq!(fx.state.members[&m.user()].avatar, None);
    // A member's avatar is theirs only: nobody sets anyone else's (the event is the author's).
    assert_eq!(fx.state.members[&fx.owner.user()].avatar, None);
}

#[test]
fn image_refs_are_validated() {
    let mut fx = Fx::new();
    let m = fx.member("m");
    let o = fx.owner.clone();
    let big = ImageRef { size: crate::image::MAX_IMAGE_BYTES + 1, ..img(1) };
    let svg = ImageRef { mime: "image/svg+xml".into(), ..img(1) };
    let empty = ImageRef { size: 0, ..img(1) };
    for bad in [big, svg, empty] {
        assert!(is_reject(&fx.try_apply(&m, Body::ProfileImage { image: Some(bad.clone()) })));
        assert!(is_reject(&fx.try_apply(&o, Body::ServerIcon { image: Some(bad) })));
    }
    fx.ok(&m, Body::ProfileImage { image: Some(ImageRef { mime: "image/png".into(), size: crate::image::MAX_IMAGE_BYTES, ..img(1) }) });
}

#[test]
fn only_the_owner_sets_the_server_icon() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    assert!(is_reject(&fx.try_apply(&m, Body::ServerIcon { image: Some(img(1)) })));
    assert!(is_reject(&fx.try_apply(&m, Body::ServerIcon { image: None })));
    let s = Identity::generate();
    assert!(is_reject(&fx.try_apply(&s, Body::ServerIcon { image: Some(img(1)) })), "a stranger is rejected, not buffered");
    assert_eq!(fx.state.icon, None);
    let e = fx.peek(&o, Body::ServerIcon { image: Some(img(1)) });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::ServerRenamed));
    fx.seqs.insert(o.user(), e.event.seq);
    assert_eq!(fx.state.icon, Some(img(1)));
    fx.ok(&o, Body::ServerIcon { image: None });
    assert_eq!(fx.state.icon, None);
}

// ------------------------------------------------------------------ hosting nodes

#[test]
fn only_the_owner_lists_hosting_nodes() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let node = fx.member("node");
    assert!(is_reject(&fx.try_apply(&m, Body::HostingNodes { nodes: vec![node.user()] })));
    assert!(fx.state.hosting_nodes.is_empty());
    let e = fx.peek(&o, Body::HostingNodes { nodes: vec![node.user()] });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Members));
    fx.seqs.insert(o.user(), e.event.seq);
    assert!(fx.state.is_hosting_node(&node.user()));
    assert!(!fx.state.is_hosting_node(&m.user()));
    assert_eq!(fx.state.active_hosting_nodes(), vec![node.user()]);
    // The latest list replaces the previous one.
    fx.ok(&o, Body::HostingNodes { nodes: vec![] });
    assert!(!fx.state.is_hosting_node(&node.user()));
}

#[test]
fn hosting_node_lists_are_bounded_and_distinct() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let n = fx.member("n");
    let twice = Body::HostingNodes { nodes: vec![n.user(), n.user()] };
    assert!(is_reject(&fx.try_apply(&o, twice)));
    let many: Vec<UserId> = (0..=MAX_HOSTING_NODES).map(|_| Identity::generate().user()).collect();
    assert!(is_reject(&fx.try_apply(&o, Body::HostingNodes { nodes: many })));
}

#[test]
fn a_listed_node_counts_only_while_a_member() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let stranger = Identity::generate();
    let n = fx.member("n");
    fx.ok(&o, Body::HostingNodes { nodes: vec![stranger.user(), n.user()] });
    // A listed user that never joined is not a node.
    assert!(!fx.state.is_hosting_node(&stranger.user()));
    assert_eq!(fx.state.active_hosting_nodes(), vec![n.user()]);
    // Once removed, a listed node no longer counts.
    let head = fx.state.heads[&n.user()].seq;
    fx.ok(&o, Body::MemberRemove { user: n.user(), last_seq: head });
    assert!(!fx.state.is_hosting_node(&n.user()));
    assert!(fx.state.active_hosting_nodes().is_empty());
}

#[test]
fn dms_carry_no_images() {
    let a = Identity::generate();
    let b = Identity::generate();
    let st = ConvState::new_dm(a.user(), b.user());
    let e = raw(&a, st.conv, 1, hlc_from_ms(T0), Body::ProfileImage { image: Some(img(1)) });
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));
}

/// A server with an owner, `general` (text), `voice` (voice) and an owner invite that never
/// expires. Tracks seqs per author and a global hlc clock.
struct Fx {
    conv: ConvId,
    state: ConvState,
    owner: Identity,
    general: ChannelId,
    voice: ChannelId,
    invite: [u8; 32],
    seqs: HashMap<UserId, u64>,
    clock_ms: u64,
    log: Vec<StoredEvent>,
}

impl Fx {
    fn new() -> Self {
        let owner = Identity::generate();
        let g = raw(&owner, ConvId::default(), 1, hlc_from_ms(T0), Body::Genesis { name: "Test".into(), owner: owner.user(), nonce: [1; 16] });
        let conv = g.conv();
        let mut state = ConvState::new_server(conv);
        assert_eq!(state.apply(&g, NOW), (Verdict::Accept, Change::ServerRenamed));
        let mut fx = Fx {
            conv,
            state,
            owner: owner.clone(),
            general: EventId::default(),
            voice: EventId::default(),
            invite: [7; 32],
            seqs: HashMap::from([(owner.user(), 1)]),
            clock_ms: T0,
            log: vec![g],
        };
        fx.ok(&owner, named("Owner"));
        fx.general = fx.ok(&owner, Body::ChannelCreate { name: "general".into(), kind: ChannelKind::Text, position: 0 }).id;
        fx.voice = fx.ok(&owner, Body::ChannelCreate { name: "voice".into(), kind: ChannelKind::Voice, position: 0 }).id;
        fx.ok(&owner, Body::InviteCreate { invite_pk: [7; 32], expires_ms: NEVER, max_uses: 0 });
        fx
    }

    /// The next event of `who` (next seq, next second), not applied, seq not consumed.
    fn peek(&mut self, who: &Identity, body: Body) -> StoredEvent {
        self.clock_ms += 1000;
        let seq = self.seqs.get(&who.user()).copied().unwrap_or(0) + 1;
        raw(who, self.conv, seq, hlc_from_ms(self.clock_ms), body)
    }

    /// Apply the next event of `who`; consumes the seq only if accepted.
    fn try_apply(&mut self, who: &Identity, body: Body) -> Verdict {
        let e = self.peek(who, body);
        let (v, _) = self.state.apply(&e, NOW);
        if v.is_accept() {
            self.seqs.insert(who.user(), e.event.seq);
            self.log.push(e);
        }
        v
    }

    /// Apply the next event of `who`, which must be accepted.
    fn ok(&mut self, who: &Identity, body: Body) -> StoredEvent {
        let e = self.peek(who, body);
        let (v, _) = self.state.apply(&e, NOW);
        assert_eq!(v, Verdict::Accept, "{:?}", e.event.body);
        self.seqs.insert(who.user(), e.event.seq);
        self.log.push(e.clone());
        e
    }

    fn next_seq(&self, who: &Identity) -> u64 { self.seqs.get(&who.user()).copied().unwrap_or(0) + 1 }

    /// A new member admitted by the owner with the default invite, with a Profile.
    fn member(&mut self, name: &str) -> Identity {
        let id = Identity::generate();
        let owner = self.owner.clone();
        let from_seq = self.next_seq(&id);
        self.ok(&owner, Body::MemberAdmit { user: id.user(), invite_pk: self.invite, from_seq });
        self.ok(&id, named(name));
        id
    }
}

fn is_reject(v: &Verdict) -> bool { matches!(v, Verdict::Reject(_)) }

// ------------------------------------------------------------------ rule 1: genesis, version, conv

#[test]
fn genesis_is_applied() {
    let fx = Fx::new();
    assert_eq!(fx.state.owner, Some(fx.owner.user()));
    assert_eq!(fx.state.name, "Test");
    assert!(fx.state.is_member(&fx.owner.user()));
    assert!(fx.state.is_owner(&fx.owner.user()));
    assert_eq!(fx.state.members[&fx.owner.user()].admits, vec![1]);
    assert_eq!(fx.state.display_name(&fx.owner.user()), "Owner");
    // the same genesis again is stale
    let g = fx.log[0].clone();
    let mut st = fx.state.clone();
    assert_eq!(st.apply(&g, NOW).0, Verdict::Stale);
}

#[test]
fn genesis_shape_rules() {
    let owner = Identity::generate();
    let body = || Body::Genesis { name: "S".into(), owner: owner.user(), nonce: [0; 16] };

    // server must be [0; 32]: the event's own id is the conv, but it carries a non-zero server
    let e = raw(&owner, ConvId([9; 32]), 1, 1, body());
    let st = ConvState::new_server(ConvId::from_event(&e.id));
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));

    // id must equal conv
    let e = raw(&owner, ConvId::default(), 1, 1, body());
    let st = ConvState::new_server(ConvId([3; 32]));
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));

    // seq must be 1
    let e = raw(&owner, ConvId::default(), 2, 1, body());
    let st = ConvState::new_server(e.conv());
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));

    // author must be the owner named in the body
    let other = Identity::generate();
    let e = raw(&other, ConvId::default(), 1, 1, body());
    let st = ConvState::new_server(e.conv());
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));

    // name must be valid
    let e = raw(&owner, ConvId::default(), 1, 1, Body::Genesis { name: "  ".into(), owner: owner.user(), nonce: [0; 16] });
    let st = ConvState::new_server(e.conv());
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));

    // a valid one is accepted, check() does not mutate
    let e = raw(&owner, ConvId::default(), 1, 1, body());
    let st = ConvState::new_server(e.conv());
    assert_eq!(st.check(&e.id, &e.event, NOW), Verdict::Accept);
    assert_eq!(st.owner, None);
    assert!(st.heads.is_empty());

    // genesis is not allowed in a DM
    let st = ConvState::new_dm(owner.user(), other.user());
    assert!(is_reject(&st.check(&e.id, &e.event, NOW)));
}

#[test]
fn events_before_genesis_are_gap() {
    let owner = Identity::generate();
    let g = raw(&owner, ConvId::default(), 1, 1, Body::Genesis { name: "S".into(), owner: owner.user(), nonce: [0; 16] });
    let mut st = ConvState::new_server(g.conv());
    let p = raw(&owner, g.conv(), 2, 2, named("o"));
    assert_eq!(st.apply(&p, NOW).0, Verdict::Gap); // seq gap
    let stranger = Identity::generate();
    let s1 = raw(&stranger, g.conv(), 1, 2, named("s"));
    assert_eq!(st.apply(&s1, NOW).0, Verdict::Gap); // no genesis yet
    assert_eq!(st.apply(&g, NOW).0, Verdict::Accept);
    assert_eq!(st.apply(&p, NOW).0, Verdict::Accept);
    assert_eq!(st.apply(&s1, NOW).0, Verdict::Gap); // not admitted
}

#[test]
fn version_conv_and_seq_zero() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let mut e = fx.peek(&o, named("x")).event;
    e.v = 2;
    assert!(is_reject(&fx.state.check(&EventId([1; 32]), &e, NOW)));
    let mut e = fx.peek(&o, named("x")).event;
    e.server = ConvId([4; 32]);
    assert!(is_reject(&fx.state.check(&EventId([1; 32]), &e, NOW)));
    let mut e = fx.peek(&o, named("x")).event;
    e.server = ConvId::default(); // non-genesis with the genesis marker
    assert!(is_reject(&fx.state.check(&EventId([1; 32]), &e, NOW)));
    let m = fx.member("m");
    let mut e = fx.peek(&m, named("x")).event;
    e.seq = 0;
    assert!(is_reject(&fx.state.check(&EventId([1; 32]), &e, NOW)));
}

// ------------------------------------------------------------------ rules 2 and 3: seq, hlc

#[test]
fn seq_must_be_contiguous() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let next = fx.peek(&o, named("a"));
    let mut skip = next.event.clone();
    skip.seq += 1;
    skip.hlc += 1;
    let skip = StoredEvent::from_signed(SignedEvent::sign(&o, &skip).unwrap()).unwrap();
    assert_eq!(fx.state.apply(&skip, NOW).0, Verdict::Gap);
    assert_eq!(fx.state.apply(&next, NOW).0, Verdict::Accept);
    assert_eq!(fx.state.apply(&next, NOW).0, Verdict::Stale);
    assert_eq!(fx.state.apply(&skip, NOW).0, Verdict::Accept);
    // an older seq with different content is stale too (equivocation keeps the first)
    let mut old = next.event.clone();
    old.body = named("different");
    let old = StoredEvent::from_signed(SignedEvent::sign(&o, &old).unwrap()).unwrap();
    assert_eq!(fx.state.apply(&old, NOW).0, Verdict::Stale);
    assert_eq!(fx.state.head(&o.user()), skip.event.seq);
    assert_eq!(fx.state.next_seq(&o.user()), skip.event.seq + 1);
}

#[test]
fn hlc_must_increase_and_not_be_far_future() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let prev_hlc = fx.state.heads[&o.user()].hlc;
    let seq = fx.next_seq(&o);
    for hlc in [prev_hlc, prev_hlc - 1, 0] {
        let e = raw(&o, fx.conv, seq, hlc, named("x"));
        assert!(is_reject(&fx.state.check(&e.id, &e.event, NOW)), "hlc {hlc}");
    }
    let future = raw(&o, fx.conv, seq, hlc_from_ms(NOW + MAX_FUTURE_MS + 1), named("x"));
    assert_eq!(fx.state.apply(&future, NOW).0, Verdict::Future);
    assert_eq!(fx.state.apply(&future, NOW + 1).0, Verdict::Accept);
    let edge = raw(&o, fx.conv, seq + 1, hlc_from_ms(NOW + MAX_FUTURE_MS + 1) + 1, named("y"));
    assert_eq!(fx.state.apply(&edge, NOW + 1).0, Verdict::Accept);
}

#[test]
fn malformed_events_are_rejected_even_at_a_gap() {
    let mut fx = Fx::new();
    let m = fx.member("m");
    let seq = fx.next_seq(&m) + 3;
    let e = raw(&m, fx.conv, seq, hlc_from_ms(fx.clock_ms + 1000), text(fx.general, ""));
    assert!(is_reject(&fx.state.check(&e.id, &e.event, NOW)));
    let e = raw(&m, fx.conv, seq, hlc_from_ms(fx.clock_ms + 1000), Body::MemberLeave { last_seq: 1 });
    assert!(is_reject(&fx.state.check(&e.id, &e.event, NOW)));
    let e = raw(&m, fx.conv, seq, hlc_from_ms(fx.clock_ms + 1000), text(fx.general, "fine"));
    assert_eq!(fx.state.check(&e.id, &e.event, NOW), Verdict::Gap);
    // a DM non-party at a gap position
    let a = Identity::generate();
    let b = Identity::generate();
    let dm = ConvState::new_dm(a.user(), b.user());
    let e = raw(&m, dm.conv, 5, 1, text(dm.dm_channel(), "x"));
    assert!(is_reject(&dm.check(&e.id, &e.event, NOW)));
    let e = raw(&a, dm.conv, 5, 1, text(dm.dm_channel(), "x"));
    assert_eq!(dm.check(&e.id, &e.event, NOW), Verdict::Gap);
}

// ------------------------------------------------------------------ rule 6: membership

#[test]
fn membership_needs_an_admit() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let joiner = Identity::generate();
    assert_eq!(fx.try_apply(&joiner, named("j")), Verdict::Gap);
    assert!(!fx.state.is_member(&joiner.user()));
    fx.ok(&o, Body::MemberAdmit { user: joiner.user(), invite_pk: fx.invite, from_seq: 1 });
    assert!(fx.state.is_member(&joiner.user()));
    fx.ok(&joiner, named("j"));
    assert_eq!(fx.state.display_name(&joiner.user()), "j");
    assert_eq!(fx.state.invites[&fx.invite].uses, 1);
    // a stranger's name falls back to the z32 prefix
    let s = Identity::generate().user();
    assert_eq!(fx.state.display_name(&s), s.to_z32().chars().take(8).collect::<String>());
}

#[test]
fn leave_and_readmit() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m"); // seq 1
    fx.ok(&m, text(fx.general, "hi")); // seq 2
    // bad last_seq
    assert!(is_reject(&fx.try_apply(&m, Body::MemberLeave { last_seq: 1 })));
    assert!(is_reject(&fx.try_apply(&m, Body::MemberLeave { last_seq: 4 })));
    fx.ok(&m, Body::MemberLeave { last_seq: 3 }); // seq 3, last
    assert!(!fx.state.is_member(&m.user()));
    assert_eq!(fx.state.members[&m.user()].left_at, Some(3));
    assert_eq!(fx.try_apply(&m, text(fx.general, "after")), Verdict::Gap);
    // a stale duplicate admission (from_seq 1) does not re-admit
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 1 });
    assert!(!fx.state.is_member(&m.user()));
    assert_eq!(fx.try_apply(&m, text(fx.general, "after")), Verdict::Gap);
    // a real re-admission does
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 4 });
    assert!(fx.state.is_member(&m.user()));
    assert_eq!(fx.state.members[&m.user()].admitted_from_seq, 4);
    assert_eq!(fx.state.members[&m.user()].admits, vec![1, 4]);
    fx.ok(&m, text(fx.general, "back")); // seq 4
    // leave with last_seq = seq - 1: the leave itself is accepted, later events are not
    fx.ok(&m, Body::MemberLeave { last_seq: 4 }); // seq 5
    assert_eq!(fx.state.members[&m.user()].left_at, Some(4));
    assert_eq!(fx.try_apply(&m, named("x")), Verdict::Gap);
}

#[test]
fn readmit_known_before_the_leave() {
    // the host saw the leave and re-admitted; we get the re-admit first
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m"); // seq 1
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 3 });
    assert!(fx.state.is_member(&m.user()));
    fx.ok(&m, Body::MemberLeave { last_seq: 2 }); // seq 2
    assert!(fx.state.is_member(&m.user()), "re-admission from 3 is after the leave");
    fx.ok(&m, named("back")); // seq 3
}

#[test]
fn duplicate_admit_of_a_member_is_a_noop() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let before = fx.state.members[&m.user()].clone();
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 1 });
    // only recorded in the admission log
    let mut after = fx.state.members[&m.user()].clone();
    assert_eq!(after.admit_log.len(), 2);
    after.admit_log = before.admit_log.clone();
    assert_eq!(after, before);
    assert!(is_reject(&fx.try_apply(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 0 })));
}

#[test]
fn owner_can_leave_and_loses_authority() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let seq = fx.next_seq(&o);
    fx.ok(&o, Body::MemberLeave { last_seq: seq });
    assert!(!fx.state.is_member(&o.user()));
    assert_eq!(fx.try_apply(&o, Body::ServerUpdate { name: Some("x".into()) }), Verdict::Gap);
}

// ------------------------------------------------------------------ removal

fn remove(fx: &mut Fx, who: &Identity) -> StoredEvent {
    let o = fx.owner.clone();
    let last_seq = fx.state.head(&who.user());
    fx.ok(&o, Body::MemberRemove { user: who.user(), last_seq })
}

#[test]
fn only_the_owner_removes_and_never_itself() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let n = fx.member("n");
    // a member forging a removal is rejected outright
    assert!(is_reject(&fx.try_apply(&m, Body::MemberRemove { user: n.user(), last_seq: 1 })));
    assert!(fx.state.is_member(&n.user()));
    // the owner cannot remove itself
    assert!(is_reject(&fx.try_apply(&o, Body::MemberRemove { user: o.user(), last_seq: 1 })));
    // a stranger's removal is rejected (not buffered) once the genesis is known
    let s = Identity::generate();
    let e = raw(&s, fx.conv, 1, hlc_from_ms(fx.clock_ms + 1000), Body::MemberRemove { user: n.user(), last_seq: 0 });
    assert!(is_reject(&fx.state.check(&e.id, &e.event, NOW)));
    // DMs have no membership
    let mut dm = ConvState::new_dm(m.user(), n.user());
    let e = raw(&m, dm.conv, 1, 1, Body::MemberRemove { user: n.user(), last_seq: 0 });
    assert!(is_reject(&dm.apply(&e, NOW).0));
}

#[test]
fn removal_voids_later_events_until_a_readmit() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m"); // seq 1
    let before = fx.ok(&m, text(fx.general, "before")); // seq 2
    let rm = remove(&mut fx, &m); // cut at 2
    assert_eq!(rm.event.body, Body::MemberRemove { user: m.user(), last_seq: 2 });
    assert!(!fx.state.is_member(&m.user()));
    assert!(fx.state.is_removed(&m.user()));
    assert_eq!(fx.state.active_removal(&m.user()).map(|r| r.id), Some(rm.id));
    assert!(!fx.state.can_post(&m.user(), &fx.general));
    // the removed member keeps publishing: stored for continuity, but void
    let after = fx.ok(&m, text(fx.general, "after")); // seq 3
    fx.ok(&m, named("renamed while removed")); // seq 4
    fx.ok(&m, Body::InviteCreate { invite_pk: [9; 32], expires_ms: NEVER, max_uses: 0 }); // seq 5
    assert!(fx.state.event_valid(&m.user(), before.event.seq));
    assert!(!fx.state.event_valid(&m.user(), after.event.seq));
    assert_eq!(fx.state.display_name(&m.user()), "m", "a void Profile names nobody");
    assert_eq!(fx.state.invite_status(&[9; 32], NOW).err(), Some(InviteProblem::Revoked));
    // its old admission never clears the removal, nor a self-admission at a void seq
    let from = fx.next_seq(&m) + 1;
    fx.ok(&m, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: from }); // seq 6
    assert!(fx.state.is_removed(&m.user()));
    // a re-admit from before the cut does not clear it either
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 2 });
    assert!(fx.state.is_removed(&m.user()));
    // a real re-admit from the next seq does
    let back = fx.next_seq(&m); // 7
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: back });
    assert!(fx.state.is_member(&m.user()));
    assert_eq!(fx.state.members[&m.user()].removals[0].cleared_from, Some(back));
    fx.ok(&m, named("m back"));
    assert_eq!(fx.state.display_name(&m.user()), "m back");
    // seqs between the cut and the re-admit stay void; the void invite stays dead
    assert!(!fx.state.event_valid(&m.user(), after.event.seq));
    assert!(fx.state.event_valid(&m.user(), back));
    assert_eq!(fx.state.invite_status(&[9; 32], NOW).err(), Some(InviteProblem::Revoked));
    // a second removal works the same way
    remove(&mut fx, &m);
    assert!(fx.state.is_removed(&m.user()));
    assert!(fx.state.event_valid(&m.user(), back));
}

#[test]
fn a_void_profile_image_changes_nothing() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    fx.ok(&m, Body::ProfileImage { image: Some(img(1)) });
    remove(&mut fx, &m);
    // a removed member's avatar change or clear is void: stored, with no effect
    let e = fx.peek(&m, Body::ProfileImage { image: Some(img(2)) });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Nothing));
    fx.seqs.insert(m.user(), e.event.seq);
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(1)));
    fx.ok(&m, Body::ProfileImage { image: None });
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(1)));
    // a re-admit does not revive the void ones; a new one after it counts
    let back = fx.next_seq(&m);
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: back });
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(1)));
    fx.ok(&m, Body::ProfileImage { image: Some(img(3)) });
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(3)));
    // the owner's icon is never void
    fx.ok(&o, Body::ServerIcon { image: Some(img(4)) });
    assert_eq!(fx.state.icon, Some(img(4)));
}

#[test]
fn a_late_removal_hides_an_avatar_set_after_its_cut() {
    // the avatar arrives first, the removal whose cut precedes it later: the avatar goes
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m"); // seq 1
    fx.ok(&m, Body::ProfileImage { image: Some(img(1)) }); // seq 2
    fx.ok(&m, Body::ProfileImage { image: Some(img(2)) }); // seq 3
    fx.ok(&o, Body::MemberRemove { user: m.user(), last_seq: 2 });
    assert_eq!(fx.state.members[&m.user()].avatar, Some(img(1)));
}

#[test]
fn a_removed_members_own_invites_stay_dead() {
    let mut fx = Fx::new();
    let host = fx.member("host");
    let m = fx.member("m");
    let mine = [40; 32];
    fx.ok(&m, Body::InviteCreate { invite_pk: mine, expires_ms: NEVER, max_uses: 0 });
    assert!(fx.state.invite_status(&mine, NOW).is_ok());
    // x joined through m's invite before the removal: unaffected by it.
    let x = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: x.user(), invite_pk: mine, from_seq: 1 });
    remove(&mut fx, &m);
    assert_eq!(fx.state.invite_status(&mine, NOW).err(), Some(InviteProblem::Revoked), "made before the cut");
    assert!(fx.state.is_member(&x.user()), "no cascade onto those it let in before");
    // A host that admits through it anyway (stale, or relaying on purpose) clears nothing.
    let from = fx.next_seq(&m);
    fx.ok(&host, Body::MemberAdmit { user: m.user(), invite_pk: mine, from_seq: from });
    assert!(fx.state.is_removed(&m.user()), "m came back through its own invite");
    // Nor can it bring a fresh key in.
    let y = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: y.user(), invite_pk: mine, from_seq: 1 });
    assert!(!fx.state.is_member(&y.user()) && fx.state.is_removed(&y.user()));
    // An owner's or another member's current invite brings m back.
    let hosts = [41; 32];
    fx.ok(&host, Body::InviteCreate { invite_pk: hosts, expires_ms: NEVER, max_uses: 0 });
    assert!(fx.state.invite_status(&hosts, NOW).is_ok());
    fx.ok(&host, Body::MemberAdmit { user: m.user(), invite_pk: hosts, from_seq: from });
    assert!(fx.state.is_member(&m.user()));
    // The old invite stays dead after the re-admit; a new one of m's works.
    assert_eq!(fx.state.invite_status(&mine, NOW).err(), Some(InviteProblem::Revoked));
    assert!(!fx.state.is_member(&y.user()));
    let fresh = [42; 32];
    fx.ok(&m, Body::InviteCreate { invite_pk: fresh, expires_ms: NEVER, max_uses: 0 });
    assert!(fx.state.invite_status(&fresh, NOW).is_ok());
    // The owner's invites are never cut.
    assert!(fx.state.invite_status(&fx.invite, NOW).is_ok());
}

#[test]
fn a_kick_leaves_the_short_code_alone() {
    use crate::code::marker_max_uses;
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let code = [61u8; 32];
    fx.ok(&o, Body::InviteCreate { invite_pk: code, expires_ms: NEVER, max_uses: marker_max_uses(1) });
    let before = fx.state.short_code_invites();
    remove(&mut fx, &m);
    assert_eq!(fx.state.short_code_invites(), before);
    assert!(fx.state.invite_status(&code, NOW).is_ok());
    // The removed member rejoins through it.
    let from = fx.next_seq(&m);
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: code, from_seq: from });
    assert!(fx.state.is_member(&m.user()));
}

#[test]
fn removal_ignores_an_earlier_concurrent_readmit() {
    // m left and was re-admitted; the owner, not having seen that yet, removes m with an
    // older cut. The re-admit came before the removal, so it does not undo it.
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let host = fx.member("host");
    let m = fx.member("m"); // seq 1
    fx.ok(&m, Body::MemberLeave { last_seq: 2 }); // seq 2
    fx.ok(&host, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 3 });
    fx.ok(&m, named("m again")); // seq 3
    fx.ok(&o, Body::MemberRemove { user: m.user(), last_seq: 1 });
    assert!(fx.state.is_removed(&m.user()));
    assert!(!fx.state.is_member(&m.user()));
    assert!(!fx.state.event_valid(&m.user(), 3));
    assert_eq!(fx.state.display_name(&m.user()), "m");
}

#[test]
fn early_events_of_a_removed_member_stay_valid() {
    // the removal arrives before the member's admission and events (owner first in sync)
    let mut src = Fx::new();
    let m = src.member("m"); // seq 1
    src.ok(&m, text(src.general, "one")); // seq 2
    src.ok(&m, text(src.general, "two")); // seq 3
    remove(&mut src, &m); // cut 3
    src.ok(&m, text(src.general, "void")); // seq 4
    let conv = src.conv;
    let mut order: Vec<StoredEvent> = src.log.iter().filter(|e| e.event.author == src.owner.user()).cloned().collect();
    order.extend(src.log.iter().filter(|e| e.event.author != src.owner.user()).cloned());
    let (st, applied, pending) = drain_all(conv, order);
    assert!(pending.is_empty());
    assert_eq!(applied.len(), src.log.len());
    assert_eq!(st, src.state);
    assert!(st.event_valid(&m.user(), 3));
    assert!(!st.event_valid(&m.user(), 4));
}

#[test]
fn removed_members_cannot_readmit_each_other() {
    let mut fx = Fx::new();
    let a = fx.member("a");
    let b = fx.member("b");
    remove(&mut fx, &a);
    remove(&mut fx, &b);
    let fa = fx.next_seq(&a);
    let fb = fx.next_seq(&b);
    fx.ok(&a, Body::MemberAdmit { user: b.user(), invite_pk: fx.invite, from_seq: fb });
    fx.ok(&b, Body::MemberAdmit { user: a.user(), invite_pk: fx.invite, from_seq: fa });
    assert!(fx.state.is_removed(&a.user()));
    assert!(fx.state.is_removed(&b.user()));
    // a member who was never removed can re-admit them (any member can admit anyone)
    let c = fx.member("c");
    fx.ok(&c, Body::MemberAdmit { user: a.user(), invite_pk: fx.invite, from_seq: fa + 1 });
    assert!(fx.state.is_member(&a.user()));
    // and then a's admit of b counts too, if it is past b's cut and after b's removal
    assert!(fx.state.is_removed(&b.user()), "a's admit of b was signed at a void seq");
}

#[test]
fn a_removed_member_cannot_come_back_through_a_puppet() {
    // m, removed, admits a fresh key s at a void seq; s then re-admits m. s's admission does
    // not chain back to the owner, so s vouches for nobody and is no member itself.
    let mut fx = Fx::new();
    let m = fx.member("m");
    remove(&mut fx, &m);
    let s = Identity::generate();
    fx.ok(&m, Body::MemberAdmit { user: s.user(), invite_pk: fx.invite, from_seq: 1 });
    let posted = fx.ok(&s, text(fx.general, "puppet"));
    let back = fx.next_seq(&m);
    fx.ok(&s, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: back });
    assert!(fx.state.is_removed(&m.user()), "the puppet's admit does not clear the removal");
    assert!(!fx.state.is_member(&s.user()));
    assert!(!fx.state.event_valid(&s.user(), posted.event.seq), "the puppet's messages are void");
    // a member admitted through the owner's chain still vouches
    let h = fx.member("h");
    fx.ok(&h, Body::MemberAdmit { user: s.user(), invite_pk: fx.invite, from_seq: fx.next_seq(&s) });
    assert!(fx.state.is_member(&s.user()), "admitted by a rooted member");
    assert!(fx.state.is_removed(&m.user()), "s's earlier admit of m was signed before s was rooted");
}

#[test]
fn removal_notice_check() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let n = fx.member("n");
    let rm = fx.peek(&o, Body::MemberRemove { user: m.user(), last_seq: 1 });
    assert!(fx.state.removal_of(&rm, &m.user()));
    assert!(!fx.state.removal_of(&rm, &n.user()), "names someone else");
    let forged = fx.peek(&n, Body::MemberRemove { user: m.user(), last_seq: 1 });
    assert!(!fx.state.removal_of(&forged, &m.user()), "not the owner");
    let (v, _) = fx.state.apply(&rm, NOW);
    assert!(v.is_accept());
    fx.log.push(rm.clone());
    fx.seqs.insert(o.user(), rm.event.seq);
    fx.ok(&o, Body::MemberAdmit { user: m.user(), invite_pk: fx.invite, from_seq: 2 });
    assert!(!fx.state.removal_of(&rm, &m.user()), "re-admitted since");
}

// ------------------------------------------------------------------ owner-only rules

#[test]
fn owner_only_rules() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    assert!(is_reject(&fx.try_apply(&m, Body::ChannelCreate { name: "x".into(), kind: ChannelKind::Text, position: 0 })));
    assert!(is_reject(&fx.try_apply(&m, Body::ChannelUpdate { channel: fx.general, name: Some("x".into()), position: None, deleted: None })));
    assert!(is_reject(&fx.try_apply(&m, Body::ServerUpdate { name: Some("x".into()) })));
    // a stranger's owner-only event is rejected outright, not buffered
    let s = Identity::generate();
    assert!(is_reject(&fx.try_apply(&s, Body::ServerUpdate { name: Some("x".into()) })));

    let e = fx.peek(&o, Body::ServerUpdate { name: Some("Renamed".into()) });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::ServerRenamed));
    fx.seqs.insert(o.user(), e.event.seq);
    assert_eq!(fx.state.name, "Renamed");
    let e = fx.peek(&o, Body::ServerUpdate { name: None });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Nothing));
    fx.seqs.insert(o.user(), e.event.seq);

    let e = fx.peek(&o, Body::ChannelUpdate { channel: fx.general, name: Some("lobby".into()), position: Some(3), deleted: None });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Channels));
    fx.seqs.insert(o.user(), e.event.seq);
    let ch = fx.state.channel(&fx.general).unwrap();
    assert_eq!((ch.name.as_str(), ch.position, ch.deleted), ("lobby", 3, false));
    // update of an unknown channel by the owner can never become valid
    assert!(is_reject(&fx.try_apply(&o, Body::ChannelUpdate { channel: EventId([1; 32]), name: None, position: None, deleted: Some(true) })));
    // invalid names
    assert!(is_reject(&fx.try_apply(&o, Body::ChannelCreate { name: " ".into(), kind: ChannelKind::Text, position: 0 })));
    assert!(is_reject(&fx.try_apply(&o, Body::ChannelUpdate { channel: fx.general, name: Some("a\u{7}".into()), position: None, deleted: None })));
    assert!(is_reject(&fx.try_apply(&o, Body::ServerUpdate { name: Some(String::new()) })));
}

#[test]
fn channels_sort_and_delete() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let b = fx.ok(&o, Body::ChannelCreate { name: "b".into(), kind: ChannelKind::Text, position: 1 }).id;
    let a = fx.ok(&o, Body::ChannelCreate { name: "a".into(), kind: ChannelKind::Text, position: 1 }).id;
    let v2 = fx.ok(&o, Body::ChannelCreate { name: "v2".into(), kind: ChannelKind::Voice, position: 0 }).id;
    let names: Vec<&str> = fx.state.sorted_channels().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["general", "a", "b", "v2", "voice"]);
    fx.ok(&o, Body::ChannelUpdate { channel: b, name: None, position: None, deleted: Some(true) });
    let names: Vec<&str> = fx.state.sorted_channels().iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["general", "a", "v2", "voice"]);
    assert!(fx.state.channel(&b).unwrap().deleted);
    // restore
    fx.ok(&o, Body::ChannelUpdate { channel: b, name: None, position: None, deleted: Some(false) });
    assert_eq!(fx.state.sorted_channels().len(), 5);
    let _ = (a, v2);
}

// ------------------------------------------------------------------ messages

#[test]
fn message_rules() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let e = fx.peek(&m, text(fx.general, "hello"));
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Message { id: e.id, channel: fx.general }));
    fx.seqs.insert(m.user(), e.event.seq);
    assert_eq!(fx.state.message_authors[&e.id], m.user());

    // a voice room has a chat of its own
    let v = fx.peek(&m, text(fx.voice, "in voice"));
    assert_eq!(fx.state.apply(&v, NOW), (Verdict::Accept, Change::Message { id: v.id, channel: fx.voice }));
    fx.seqs.insert(m.user(), v.event.seq);
    assert_eq!(fx.state.message_authors[&v.id], m.user());
    // unknown channel: another author's ChannelCreate may still arrive
    assert_eq!(fx.try_apply(&m, text(EventId([1; 32]), "where")), Verdict::Gap);
    // ...but the owner's own channels are always known first
    assert!(is_reject(&fx.try_apply(&o, text(EventId([1; 32]), "where"))));

    // text length in chars, not bytes
    assert_eq!(fx.try_apply(&m, text(fx.general, &"x".repeat(MAX_TEXT_CHARS))), Verdict::Accept);
    assert_eq!(fx.try_apply(&m, text(fx.general, &"é".repeat(MAX_TEXT_CHARS))), Verdict::Accept);
    assert!(is_reject(&fx.try_apply(&m, text(fx.general, &"x".repeat(MAX_TEXT_CHARS + 1)))));
    // attachments
    let ten: Vec<Attachment> = (0..MAX_ATTACHMENTS).map(|i| att(&format!("f{i}.png"))).collect();
    assert_eq!(fx.try_apply(&m, Body::Message { channel: fx.general, text: String::new(), attachments: ten.clone() }), Verdict::Accept);
    let mut eleven = ten;
    eleven.push(att("one-too-many"));
    assert!(is_reject(&fx.try_apply(&m, Body::Message { channel: fx.general, text: "x".into(), attachments: eleven })));
    assert!(is_reject(&fx.try_apply(&m, Body::Message { channel: fx.general, text: "x".into(), attachments: vec![att("")] })));
    let mut long_mime = att("a");
    long_mime.mime = "x".repeat(MAX_MIME_CHARS + 1);
    assert!(is_reject(&fx.try_apply(&m, Body::Message { channel: fx.general, text: "x".into(), attachments: vec![long_mime] })));
    // empty message
    assert!(is_reject(&fx.try_apply(&m, text(fx.general, ""))));
    assert!(fx.state.can_post(&m.user(), &fx.general));
    assert!(fx.state.can_post(&m.user(), &fx.voice));
    assert!(!fx.state.can_post(&Identity::generate().user(), &fx.general));
    assert!(!fx.state.can_post(&Identity::generate().user(), &fx.voice));
}

#[test]
fn message_to_a_deleted_channel_is_accepted_but_not_postable() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    fx.ok(&o, Body::ChannelUpdate { channel: fx.general, name: None, position: None, deleted: Some(true) });
    assert!(!fx.state.can_post(&m.user(), &fx.general));
    // a member that had not seen the deletion yet: accepted, so every replica converges
    assert_eq!(fx.try_apply(&m, text(fx.general, "concurrent")), Verdict::Accept);
}

#[test]
fn voice_room_chat_follows_the_text_channel_rules() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let a = fx.member("a");
    let b = fx.member("b");
    // attachments, deletes and their authority work as in a text channel
    let with_file = Body::Message { channel: fx.voice, text: String::new(), attachments: vec![att("clip.png")] };
    let ma = fx.ok(&a, with_file).id;
    let mb = fx.ok(&b, text(fx.voice, "b here")).id;
    assert!(is_reject(&fx.try_apply(&b, Body::Delete { target: ma })));
    fx.ok(&a, Body::Delete { target: ma });
    fx.ok(&o, Body::Delete { target: mb });
    assert!(fx.state.deleted.contains(&ma) && fx.state.deleted.contains(&mb));
    // same body rules
    assert!(is_reject(&fx.try_apply(&a, text(fx.voice, ""))));
    assert!(is_reject(&fx.try_apply(&a, text(fx.voice, &"x".repeat(MAX_TEXT_CHARS + 1)))));
    // a non-member cannot post
    let stranger = Identity::generate();
    assert!(!fx.state.can_post(&stranger.user(), &fx.voice));
    // a deleted voice room: not postable, but a concurrent message is accepted, like a text channel
    fx.ok(&o, Body::ChannelUpdate { channel: fx.voice, name: None, position: None, deleted: Some(true) });
    assert!(!fx.state.can_post(&a.user(), &fx.voice));
    assert_eq!(fx.try_apply(&a, text(fx.voice, "concurrent")), Verdict::Accept);
    // an unknown room: Gap for a member, Reject for the owner (as for text channels)
    assert_eq!(fx.try_apply(&a, text(EventId([7; 32]), "where")), Verdict::Gap);
    assert!(is_reject(&fx.try_apply(&o, text(EventId([7; 32]), "where"))));
}

// ------------------------------------------------------------------ deletes

#[test]
fn delete_authority() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let a = fx.member("a");
    let b = fx.member("b");
    let ma = fx.ok(&a, text(fx.general, "a1")).id;
    let ma2 = fx.ok(&a, text(fx.general, "a2")).id;
    let mo = fx.ok(&o, text(fx.general, "o1")).id;
    // someone else's message
    assert!(is_reject(&fx.try_apply(&b, Body::Delete { target: ma })));
    assert!(is_reject(&fx.try_apply(&a, Body::Delete { target: mo })));
    // own message
    let e = fx.peek(&a, Body::Delete { target: ma });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Deleted { target: ma }));
    fx.seqs.insert(a.user(), e.event.seq);
    assert!(fx.state.deleted.contains(&ma));
    // owner deletes anyone's; deleting twice is fine
    assert_eq!(fx.try_apply(&o, Body::Delete { target: ma2 }), Verdict::Accept);
    assert_eq!(fx.try_apply(&o, Body::Delete { target: ma }), Verdict::Accept);
    // unknown target: only the owner can be waiting for another author's message
    assert!(is_reject(&fx.try_apply(&a, Body::Delete { target: EventId([3; 32]) })));
    assert_eq!(fx.try_apply(&o, Body::Delete { target: EventId([3; 32]) }), Verdict::Gap);
    // non-message events cannot be deleted (never known as messages)
    let profile_id = fx.log[1].id;
    assert!(is_reject(&fx.try_apply(&a, Body::Delete { target: profile_id })));
}

// ------------------------------------------------------------------ invites

#[test]
fn invite_create_and_revoke() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let a = fx.member("a");
    let b = fx.member("b");
    let pk = [42; 32];
    let e = fx.peek(&a, Body::InviteCreate { invite_pk: pk, expires_ms: NOW + 1000, max_uses: 1 });
    assert_eq!(fx.state.apply(&e, NOW), (Verdict::Accept, Change::Invites));
    fx.seqs.insert(a.user(), e.event.seq);
    assert_eq!(fx.state.invites[&pk].creator, a.user());
    assert!(is_reject(&fx.try_apply(&b, Body::InviteCreate { invite_pk: pk, expires_ms: NEVER, max_uses: 0 })));
    assert!(is_reject(&fx.try_apply(&b, Body::InviteRevoke { invite_pk: pk })));
    assert_eq!(fx.try_apply(&a, Body::InviteRevoke { invite_pk: pk }), Verdict::Accept);
    assert!(fx.state.invites[&pk].revoked);
    assert_eq!(fx.try_apply(&a, Body::InviteRevoke { invite_pk: pk }), Verdict::Accept); // idempotent
    // the owner may revoke anyone's
    let pk2 = [43; 32];
    fx.ok(&b, Body::InviteCreate { invite_pk: pk2, expires_ms: NEVER, max_uses: 0 });
    assert_eq!(fx.try_apply(&o, Body::InviteRevoke { invite_pk: pk2 }), Verdict::Accept);
    // unknown invite: a member can only revoke its own (known), the owner may wait
    assert!(is_reject(&fx.try_apply(&a, Body::InviteRevoke { invite_pk: [44; 32] })));
    assert_eq!(fx.try_apply(&o, Body::InviteRevoke { invite_pk: [44; 32] }), Verdict::Gap);
}

#[test]
fn admit_invite_rules_and_status() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let host = fx.member("host");
    // unknown invite: its creator's event may still arrive
    let j = Identity::generate();
    assert_eq!(fx.try_apply(&host, Body::MemberAdmit { user: j.user(), invite_pk: [50; 32], from_seq: 1 }), Verdict::Gap);
    assert_eq!(fx.state.invite_status(&[50; 32], NOW), Err(InviteProblem::Unknown));

    // expiry is judged at the admit's hlc, deterministically
    let pk = [51; 32];
    let expires = fx.clock_ms + 5_000;
    fx.ok(&o, Body::InviteCreate { invite_pk: pk, expires_ms: expires, max_uses: 2 });
    assert!(fx.state.invite_status(&pk, expires).is_ok());
    assert_eq!(fx.state.invite_status(&pk, expires + 1), Err(InviteProblem::Expired));
    let j1 = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: j1.user(), invite_pk: pk, from_seq: 1 }); // within 5 s
    fx.clock_ms = expires + 10_000;
    let j2 = Identity::generate();
    assert!(is_reject(&fx.try_apply(&host, Body::MemberAdmit { user: j2.user(), invite_pk: pk, from_seq: 1 })));

    // max_uses and revocation are host policy (invite_status), not event validation
    let pk3 = [52; 32];
    fx.ok(&o, Body::InviteCreate { invite_pk: pk3, expires_ms: NEVER, max_uses: 1 });
    let j3 = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: j3.user(), invite_pk: pk3, from_seq: 1 });
    assert_eq!(fx.state.invite_status(&pk3, NOW), Err(InviteProblem::UsedUp));
    let j4 = Identity::generate();
    assert_eq!(fx.try_apply(&host, Body::MemberAdmit { user: j4.user(), invite_pk: pk3, from_seq: 1 }), Verdict::Accept);
    assert_eq!(fx.state.invites[&pk3].uses, 2);
    fx.ok(&o, Body::InviteRevoke { invite_pk: pk3 });
    assert_eq!(fx.state.invite_status(&pk3, NOW), Err(InviteProblem::Revoked));
    let j5 = Identity::generate();
    assert_eq!(fx.try_apply(&host, Body::MemberAdmit { user: j5.user(), invite_pk: pk3, from_seq: 1 }), Verdict::Accept);
    // unlimited invite
    assert!(fx.state.invite_status(&fx.invite, NOW).is_ok());
    assert_eq!(InviteProblem::Expired.reject_code(), RejectCode::InviteExpired);
    assert_eq!(InviteProblem::Revoked.reject_code(), RejectCode::BadInvite);
    assert!(!InviteProblem::UsedUp.message().is_empty());
}

// ------------------------------------------------------------------ names

#[test]
fn name_rules() {
    let mut fx = Fx::new();
    let m = fx.member("m");
    for bad in ["", "   ", "a\nb", "tab\there"] {
        assert!(is_reject(&fx.try_apply(&m, named(bad))), "{bad:?}");
    }
    assert!(is_reject(&fx.try_apply(&m, named(&"x".repeat(MAX_NAME_CHARS + 1)))));
    assert_eq!(fx.try_apply(&m, named(&"ü".repeat(MAX_NAME_CHARS))), Verdict::Accept);
    assert_eq!(fx.try_apply(&m, named("Zoë 🎧")), Verdict::Accept);
    assert_eq!(fx.state.display_name(&m.user()), "Zoë 🎧");
    assert!(validate_name("ok").is_ok());
    assert!(validate_name("").is_err());
    assert!(validate_message("hi", &[]).is_ok());
    assert!(validate_message("", &[]).is_err());
}

// ------------------------------------------------------------------ DMs

#[test]
fn dm_rules() {
    let a = Identity::generate();
    let b = Identity::generate();
    let c = Identity::generate();
    let mut st = ConvState::new_dm(a.user(), b.user());
    assert_eq!(st.conv, ConvId::dm(&b.user(), &a.user()));
    let ch = st.dm_channel();
    let conv = st.conv;
    let m1 = raw(&a, conv, 1, 10, text(ch, "hi b"));
    assert_eq!(st.apply(&m1, NOW), (Verdict::Accept, Change::Message { id: m1.id, channel: ch }));
    let m2 = raw(&b, conv, 1, 11, text(ch, "hi a"));
    assert_eq!(st.apply(&m2, NOW).0, Verdict::Accept);
    // wrong channel, non-party, non-message bodies
    assert!(is_reject(&st.check(&EventId([1; 32]), &raw(&a, conv, 2, 12, text(EventId([9; 32]), "x")).event, NOW)));
    let cm = raw(&c, conv, 1, 12, text(ch, "intruder"));
    assert!(is_reject(&st.apply(&cm, NOW).0));
    for body in [
        named("a"),
        Body::InviteCreate { invite_pk: [1; 32], expires_ms: NEVER, max_uses: 0 },
        Body::MemberLeave { last_seq: 2 },
        Body::ServerUpdate { name: Some("x".into()) },
    ] {
        let e = raw(&a, conv, 2, 12, body);
        assert!(is_reject(&st.check(&e.id, &e.event, NOW)));
    }
    // deletes: own only, target must be known
    let d_other = raw(&a, conv, 2, 13, Body::Delete { target: m2.id });
    assert!(is_reject(&st.apply(&d_other, NOW).0));
    let d_unknown = raw(&a, conv, 2, 13, Body::Delete { target: EventId([8; 32]) });
    assert!(is_reject(&st.apply(&d_unknown, NOW).0));
    let d_own = raw(&a, conv, 2, 13, Body::Delete { target: m1.id });
    assert_eq!(st.apply(&d_own, NOW), (Verdict::Accept, Change::Deleted { target: m1.id }));
    assert!(st.is_member(&a.user()) && st.is_member(&b.user()) && !st.is_member(&c.user()));
    assert!(st.can_post(&a.user(), &ch));
    assert!(!st.can_post(&a.user(), &EventId([9; 32])));
    assert!(!st.can_post(&c.user(), &ch));
    // events of the DM are not valid in a server state and vice versa
    let server = ConvState::new_server(ConvId([1; 32]));
    assert!(is_reject(&server.check(&m1.id, &m1.event, NOW)));
}

// ------------------------------------------------------------------ sync helpers

#[test]
fn sync_heads_and_author_order() {
    let mut fx = Fx::new();
    let a = fx.member("a");
    let b = fx.member("b");
    fx.ok(&a, text(fx.general, "x"));
    let heads = fx.state.sync_heads();
    assert!(heads.0.windows(2).all(|w| w[0].0 < w[1].0));
    let map = heads.to_map();
    assert_eq!(map[&fx.owner.user()], fx.next_seq(&fx.owner) - 1);
    assert_eq!(map[&a.user()], 2);
    assert_eq!(map[&b.user()], 1);
    assert_eq!(fx.state.sync_author_order(), vec![fx.owner.user(), a.user(), b.user()]);
}

// ------------------------------------------------------------------ convergence

/// A history with the order-sensitive cases: a message concurrent with its channel's
/// deletion, an admission concurrent with its invite's revocation, a re-admission, deletes,
/// renames. Returns the events in a valid order and the state they produce.
fn scenario() -> (ConvId, Vec<StoredEvent>, ConvState) {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let host = Identity::generate();
    let a = Identity::generate();
    let b = Identity::generate();
    let c = Identity::generate();
    fx.ok(&o, Body::MemberAdmit { user: host.user(), invite_pk: fx.invite, from_seq: 1 });
    fx.ok(&host, named("host"));
    let inv2 = [2; 32];
    fx.ok(&host, Body::InviteCreate { invite_pk: inv2, expires_ms: NEVER, max_uses: 0 });
    fx.ok(&host, Body::MemberAdmit { user: a.user(), invite_pk: inv2, from_seq: 1 });
    fx.ok(&a, named("a"));
    fx.ok(&host, Body::MemberAdmit { user: b.user(), invite_pk: inv2, from_seq: 1 });
    fx.ok(&b, named("b"));
    let random = fx.ok(&o, Body::ChannelCreate { name: "random".into(), kind: ChannelKind::Text, position: 1 }).id;
    let m1 = fx.ok(&a, text(fx.general, "hello")).id;
    let m2 = fx.ok(&b, text(fx.general, "hi")).id;
    fx.ok(&a, text(random, "in random"));
    fx.ok(&o, Body::ChannelUpdate { channel: random, name: None, position: None, deleted: Some(true) });
    fx.ok(&a, text(random, "posted before seeing the delete"));
    fx.ok(&o, Body::InviteRevoke { invite_pk: inv2 });
    fx.ok(&host, Body::MemberAdmit { user: c.user(), invite_pk: inv2, from_seq: 1 });
    fx.ok(&c, named("c"));
    fx.ok(&c, text(fx.general, "c here"));
    fx.ok(&b, Body::MemberLeave { last_seq: 3 });
    fx.ok(&host, Body::MemberAdmit { user: b.user(), invite_pk: fx.invite, from_seq: 4 });
    fx.ok(&b, named("b again"));
    fx.ok(&b, text(fx.general, "back"));
    fx.ok(&a, Body::Delete { target: m1 });
    fx.ok(&o, Body::Delete { target: m2 });
    fx.ok(&a, Body::InviteCreate { invite_pk: [3; 32], expires_ms: NEVER, max_uses: 0 });
    fx.ok(&a, Body::InviteRevoke { invite_pk: [3; 32] });
    fx.ok(&o, Body::ServerUpdate { name: Some("Renamed".into()) });
    fx.ok(&o, Body::ChannelUpdate { channel: fx.general, name: Some("lobby".into()), position: Some(2), deleted: None });
    fx.ok(&host, named("host 2"));
    // voice room chat: a message, a delete, and a post that raced the room's deletion
    let den = fx.ok(&o, Body::ChannelCreate { name: "den".into(), kind: ChannelKind::Voice, position: 1 }).id;
    let v1 = fx.ok(&a, text(fx.voice, "voice chat")).id;
    fx.ok(&c, text(den, "in den"));
    fx.ok(&a, Body::Delete { target: v1 });
    fx.ok(&o, Body::ChannelUpdate { channel: den, name: None, position: None, deleted: Some(true) });
    fx.ok(&c, text(den, "posted before seeing the room go"));
    fx.ok(&a, Body::ProfileImage { image: Some(img(1)) });
    fx.ok(&a, Body::ProfileImage { image: Some(img(2)) });
    fx.ok(&b, Body::ProfileImage { image: Some(img(3)) });
    fx.ok(&b, Body::ProfileImage { image: None });
    fx.ok(&o, Body::ServerIcon { image: Some(img(4)) });
    // r is removed: it posted before, posted once more concurrently with the removal, kept
    // publishing (void), tried to re-admit itself and was re-admitted by the host
    let r = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: r.user(), invite_pk: fx.invite, from_seq: 1 });
    fx.ok(&r, named("r"));
    fx.ok(&r, text(fx.general, "before the removal"));
    fx.ok(&r, Body::ProfileImage { image: Some(img(5)) });
    let r_inv = [5; 32];
    fx.ok(&r, Body::InviteCreate { invite_pk: r_inv, expires_ms: NEVER, max_uses: 0 });
    let e = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: e.user(), invite_pk: r_inv, from_seq: 1 });
    fx.ok(&e, named("e"));
    let cut = fx.next_seq(&r) - 1;
    fx.ok(&r, text(fx.general, "concurrent with the removal"));
    fx.ok(&o, Body::MemberRemove { user: r.user(), last_seq: cut });
    fx.ok(&r, named("void name"));
    fx.ok(&r, Body::ProfileImage { image: Some(img(6)) });
    fx.ok(&r, Body::InviteCreate { invite_pk: [4; 32], expires_ms: NEVER, max_uses: 0 });
    let late = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: late.user(), invite_pk: r_inv, from_seq: 1 });
    fx.ok(&late, named("late"));
    let self_from = fx.next_seq(&r) + 1;
    fx.ok(&r, Body::MemberAdmit { user: r.user(), invite_pk: fx.invite, from_seq: self_from });
    let back = fx.next_seq(&r);
    fx.ok(&host, Body::MemberAdmit { user: r.user(), invite_pk: r_inv, from_seq: back });
    fx.ok(&host, Body::MemberAdmit { user: r.user(), invite_pk: fx.invite, from_seq: back });
    fx.ok(&r, named("r back"));
    fx.ok(&r, text(fx.general, "back again"));
    // d is removed and stays out; its removal and admission arrive in any order
    let d = Identity::generate();
    fx.ok(&host, Body::MemberAdmit { user: d.user(), invite_pk: fx.invite, from_seq: 1 });
    fx.ok(&d, named("d"));
    fx.ok(&d, Body::ProfileImage { image: Some(img(7)) });
    fx.ok(&o, Body::MemberRemove { user: d.user(), last_seq: 2 });
    fx.ok(&d, text(fx.general, "void"));
    fx.ok(&d, Body::ProfileImage { image: Some(img(8)) });

    // sanity of the reference state
    let st = &fx.state;
    assert!(st.is_member(&r.user()));
    assert!(st.event_valid(&r.user(), cut) && !st.event_valid(&r.user(), cut + 1) && st.event_valid(&r.user(), back));
    assert_eq!(st.display_name(&r.user()), "r back");
    assert_eq!(st.invite_status(&[4; 32], NOW).err(), Some(InviteProblem::Revoked));
    assert!(st.is_removed(&d.user()) && !st.is_member(&d.user()));
    assert_eq!(st.display_name(&d.user()), "d");
    assert!(st.is_member(&e.user()), "joined through r's invite before the removal");
    assert!(st.is_removed(&late.user()) && !st.is_member(&late.user()), "joined through r's invite after it");
    assert_eq!(st.invite_status(&r_inv, NOW).err(), Some(InviteProblem::Revoked));
    assert_eq!(st.members[&r.user()].avatar, Some(img(5)), "r's void avatar never shows");
    assert_eq!(st.members[&d.user()].avatar, Some(img(7)));
    for u in [host.user(), a.user(), b.user(), c.user()] {
        assert!(st.is_member(&u));
    }
    assert_eq!(st.members[&b.user()].admits, vec![1, 4]);
    assert_eq!(st.members[&b.user()].last_leave, Some(3));
    assert_eq!(st.display_name(&b.user()), "b again");
    assert!(st.channels[&random].deleted);
    assert_eq!(st.members[&a.user()].avatar, Some(img(2)));
    assert_eq!(st.members[&b.user()].avatar, None);
    assert_eq!(st.icon, Some(img(4)));
    assert!(st.invites[&inv2].revoked);
    assert_eq!(st.invites[&inv2].uses, 3);
    assert_eq!(st.invites[&fx.invite].uses, 6);
    assert_eq!(st.name, "Renamed");
    assert!(st.deleted.contains(&m1) && st.deleted.contains(&m2) && st.deleted.contains(&v1));
    assert!(st.channels[&den].deleted);
    (fx.conv, fx.log.clone(), fx.state.clone())
}

fn drain_all(conv: ConvId, events: Vec<StoredEvent>) -> (ConvState, Vec<StoredEvent>, PendingBuffer) {
    let mut st = ConvState::new_server(conv);
    let mut pending = PendingBuffer::new();
    let mut applied = Vec::new();
    for e in events {
        let (_, out) = pending.ingest(&mut st, e, NOW);
        applied.extend(out.into_iter().map(|(e, _)| e));
    }
    (st, applied, pending)
}

#[test]
fn shuffled_delivery_converges() {
    let (conv, events, reference) = scenario();
    for seed in 0..40u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut evs = events.clone();
        evs.shuffle(&mut rng);
        let (st, applied, pending) = drain_all(conv, evs);
        assert!(pending.is_empty(), "seed {seed}: {} left pending", pending.len());
        assert_eq!(applied.len(), events.len(), "seed {seed}");
        assert_eq!(st, reference, "seed {seed}");
        // the applied order is a valid dependency order for plain `apply`
        let mut replay = ConvState::new_server(conv);
        for e in &applied {
            assert_eq!(replay.apply(e, NOW).0, Verdict::Accept, "seed {seed}");
        }
        assert_eq!(replay, reference);
    }
}

#[test]
fn worst_case_orders_converge() {
    let (conv, events, reference) = scenario();
    // fully reversed
    let mut rev = events.clone();
    rev.reverse();
    assert_eq!(drain_all(conv, rev).0, reference);
    // grouped by author, highest seq first, authors in reverse id order
    let mut grouped = events.clone();
    grouped.sort_by_key(|e| std::cmp::Reverse((e.event.author, e.event.seq)));
    assert_eq!(drain_all(conv, grouped).0, reference);
    // duplicates delivered many times
    let mut dup = events.clone();
    dup.extend(events.iter().cloned());
    dup.reverse();
    dup.extend(events.iter().cloned());
    let (st, applied, pending) = drain_all(conv, dup);
    assert_eq!(st, reference);
    assert_eq!(applied.len(), events.len());
    assert!(pending.is_empty());
}

#[test]
fn rebuild_is_deterministic_and_matches_live() {
    let (conv, events, reference) = scenario();
    for seed in 0..20u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut evs = events.clone();
        evs.shuffle(&mut rng);
        if seed % 2 == 0 {
            evs.extend(events.iter().take(5).cloned()); // duplicates are ignored
        }
        assert_eq!(ConvState::rebuild(conv, None, evs, NOW), reference, "seed {seed}");
    }
    // a clock that went backwards since the events were accepted does not hold them back
    assert_eq!(ConvState::rebuild(conv, None, events.clone(), 0), reference);
    // empty input
    let empty = ConvState::rebuild(conv, None, Vec::new(), NOW);
    assert_eq!(empty, ConvState::new_server(conv));
}

#[test]
fn rebuild_from_partial_input() {
    let (conv, events, reference) = scenario();
    // state events only (no messages): holes are tolerated, deletes of unknown messages are
    // applied as trusted, membership and invites are intact
    let state_only: Vec<StoredEvent> = events.iter().filter(|e| !matches!(e.event.body, Body::Message { .. })).cloned().collect();
    let st = ConvState::rebuild(conv, None, state_only, NOW);
    assert_eq!(st.members, reference.members);
    assert_eq!(st.invites, reference.invites);
    assert_eq!(st.channels, reference.channels);
    assert_eq!(st.deleted, reference.deleted);
    assert_eq!(st.name, reference.name);
    assert!(st.message_authors.is_empty());
    // heads are as high as the input allows (short where trailing messages are missing)
    for (u, h) in &st.heads {
        assert!(h.seq <= reference.heads[u].seq);
    }
    // a missing admission does not lose the member's events
    let no_admits: Vec<StoredEvent> = events.iter().filter(|e| !matches!(e.event.body, Body::MemberAdmit { .. })).cloned().collect();
    let st = ConvState::rebuild(conv, None, no_admits, NOW);
    assert_eq!(st.heads.len(), reference.heads.len());
    assert_eq!(st.message_authors, reference.message_authors);
    // events of a different conversation are dropped
    let mut other = events.clone();
    let stranger = Identity::generate();
    other.push(raw(&stranger, ConvId([5; 32]), 1, 1, named("elsewhere")));
    assert_eq!(ConvState::rebuild(conv, None, other, NOW), reference);
}

#[test]
fn rebuild_dm() {
    let a = Identity::generate();
    let b = Identity::generate();
    let mut st = ConvState::new_dm(a.user(), b.user());
    let ch = st.dm_channel();
    let conv = st.conv;
    let mut events = Vec::new();
    for i in 1..=5u64 {
        let who = if i % 2 == 0 { &a } else { &b };
        let seq = i.div_ceil(2);
        let e = raw(who, conv, seq, i * 10, text(ch, &format!("m{i}")));
        assert_eq!(st.apply(&e, NOW).0, Verdict::Accept);
        events.push(e);
    }
    let target = events[0].id; // b's first message
    let d = raw(&b, conv, 4, 100, Body::Delete { target });
    assert_eq!(st.apply(&d, NOW).0, Verdict::Accept);
    events.push(d);
    events.reverse();
    assert_eq!(ConvState::rebuild(conv, Some((a.user(), b.user())), events.clone(), NOW), st);
    assert_eq!(ConvState::rebuild(conv, Some((b.user(), a.user())), events, NOW).conv, conv);
}

// ------------------------------------------------------------------ pending buffer

fn fake(author: UserId, seq: u64, name_len: usize) -> StoredEvent {
    let event = Event { v: PROTOCOL_VERSION, server: ConvId([1; 32]), author, seq, hlc: seq, body: Body::Profile { name: "x".repeat(name_len) } };
    let bytes = postcard::to_stdvec(&event).unwrap();
    let signed = SignedEvent { bytes, sig: Sig64::ZERO };
    StoredEvent { id: signed.id(), signed, event, deleted: false }
}

#[test]
fn pending_limits_keep_junk_from_evicting_honest_early_events() {
    let mut fx = Fx::new();
    let m = fx.member("m");
    // An honest early event: m's next-but-one event (its predecessor is still on the way).
    let seq = fx.next_seq(&m);
    let honest = raw(&m, fx.conv, seq + 1, hlc_from_ms(fx.clock_ms + 5000), named("early"));
    let mut pending = PendingBuffer::with_limits(PendingLimits::network());
    assert_eq!(pending.ingest(&mut fx.state, honest.clone(), NOW).0, Verdict::Gap);
    // A flood of validly signed events from fresh non-member keys (each a Gap).
    for _ in 0..(MAX_PENDING_EVENTS + 50) {
        let junk = Identity::generate();
        let e = raw(&junk, fx.conv, 1, hlc_from_ms(T0), named("junk"));
        assert_eq!(pending.ingest(&mut fx.state, e, NOW).0, Verdict::Gap);
    }
    assert!(pending.contains(&m.user(), seq + 1), "the honest early event survived the flood");
    assert!(pending.len() <= 1 + PendingLimits::network().non_member_events);
    // One author far ahead of its head, or far in the future, is not buffered.
    let far = raw(&m, fx.conv, seq + 10_000, hlc_from_ms(fx.clock_ms + 6000), named("far"));
    pending.ingest(&mut fx.state, far, NOW);
    assert!(!pending.contains(&m.user(), seq + 10_000));
    let future = raw(&m, fx.conv, seq, hlc_from_ms(NOW + 2 * 3_600_000), named("future"));
    assert_eq!(pending.ingest(&mut fx.state, future, NOW).0, Verdict::Future);
    assert!(!pending.contains(&m.user(), seq));
    let future_gap = raw(&m, fx.conv, seq + 2, hlc_from_ms(NOW + 2 * 3_600_000), named("future gap"));
    pending.ingest(&mut fx.state, future_gap, NOW);
    assert!(!pending.contains(&m.user(), seq + 2));
    // A per-author quota: one member's run cannot fill the buffer either.
    let limits = PendingLimits { per_author_events: 3, ..PendingLimits::network() };
    let mut small = PendingBuffer::with_limits(limits);
    for i in 1..=10 {
        small.ingest(&mut fx.state, raw(&m, fx.conv, seq + i, hlc_from_ms(fx.clock_ms + 7000 + i), named("run")), NOW);
    }
    assert_eq!(small.len(), 3);
    assert_eq!(small.dropped(), 7, "every event refused under the limits is counted");
    // Draining still works and the counters follow.
    let next = raw(&m, fx.conv, seq, hlc_from_ms(fx.clock_ms + 4000), named("next"));
    let (v, applied) = pending.ingest(&mut fx.state, next, NOW);
    assert_eq!(v, Verdict::Accept);
    assert_eq!(applied.len(), 2, "the honest early event applied right after its predecessor");
    // The default buffer is unchanged: it takes everything up to the global caps.
    let mut plain = PendingBuffer::new();
    for _ in 0..300 {
        let junk = Identity::generate();
        plain.ingest(&mut fx.state, raw(&junk, fx.conv, 1, hlc_from_ms(T0), named("junk")), NOW);
    }
    assert_eq!(plain.len(), 300);
}

#[test]
fn pending_future_events_wait_for_the_clock() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let seq = fx.next_seq(&o);
    let later = raw(&o, fx.conv, seq, hlc_from_ms(NOW + MAX_FUTURE_MS + 60_000), named("from the future"));
    let after = raw(&o, fx.conv, seq + 1, hlc_from_ms(NOW + MAX_FUTURE_MS + 60_001), named("after"));
    let mut pending = PendingBuffer::new();
    assert_eq!(pending.ingest(&mut fx.state, after.clone(), NOW).0, Verdict::Gap);
    assert_eq!(pending.ingest(&mut fx.state, later.clone(), NOW).0, Verdict::Future);
    assert_eq!(pending.len(), 2);
    assert!(pending.drain_ready(&mut fx.state, NOW).is_empty());
    assert!(pending.drain_ready(&mut fx.state, NOW + 59_000).is_empty());
    let out = pending.drain_ready(&mut fx.state, NOW + 61_000);
    assert_eq!(out.iter().map(|(e, _)| e.id).collect::<Vec<_>>(), vec![later.id, after.id]);
    assert_eq!(out[0].1, Change::Members);
    assert!(pending.is_empty());
    assert_eq!(pending.bytes(), 0);
}

#[test]
fn pending_discards_stale_and_rejected() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let m = fx.member("m");
    let mut pending = PendingBuffer::new();
    // a stale copy of an applied event
    pending.insert(fx.log[1].clone());
    // a rejected event at the head position, and one after it
    let seq = fx.next_seq(&m);
    let bad = raw(&m, fx.conv, seq, hlc_from_ms(fx.clock_ms + 1000), Body::ServerUpdate { name: Some("x".into()) });
    let next = raw(&m, fx.conv, seq + 1, hlc_from_ms(fx.clock_ms + 2000), named("y"));
    pending.insert(bad.clone());
    pending.insert(next.clone());
    pending.insert(next.clone()); // duplicate key ignored
    assert_eq!(pending.len(), 3);
    assert!(pending.drain_ready(&mut fx.state, NOW).is_empty());
    assert!(!pending.contains(&o.user(), 2), "stale entry dropped");
    assert!(!pending.contains(&m.user(), seq), "rejected entry dropped");
    assert!(pending.contains(&m.user(), seq + 1), "blocked successor kept");
    pending.clear();
    assert!(pending.is_empty());
    assert_eq!(pending.bytes(), 0);
}

#[test]
fn pending_is_bounded_by_count() {
    let mut pending = PendingBuffer::new();
    let u = UserId([1; 32]);
    for seq in 1..=(MAX_PENDING_EVENTS as u64 + 5) {
        pending.insert(fake(u, seq, 1));
    }
    assert_eq!(pending.len(), MAX_PENDING_EVENTS);
    assert_eq!(pending.dropped(), 5, "evictions are counted");
    for seq in 1..=5 {
        assert!(!pending.contains(&u, seq), "oldest {seq} dropped");
    }
    assert!(pending.contains(&u, 6));
    assert!(pending.contains(&u, MAX_PENDING_EVENTS as u64 + 5));
    let expected: usize = pending.items.values().map(|e| e.approx_size()).sum();
    assert_eq!(pending.bytes(), expected);
}

#[test]
fn pending_is_bounded_by_bytes() {
    let mut pending = PendingBuffer::new();
    let u = UserId([2; 32]);
    for seq in 1..=24u64 {
        pending.insert(fake(u, seq, 1024 * 1024));
    }
    assert!(pending.bytes() <= MAX_PENDING_BYTES);
    assert!(pending.len() < 24);
    assert!(!pending.contains(&u, 1));
    assert!(pending.contains(&u, 24));
    let expected: usize = pending.items.values().map(|e| e.approx_size()).sum();
    assert_eq!(pending.bytes(), expected);
}

#[test]
fn ingest_reports_unblocked_events_in_order() {
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let j = Identity::generate();
    let p1 = raw(&j, fx.conv, 1, hlc_from_ms(fx.clock_ms + 10_000), named("j"));
    let p2 = raw(&j, fx.conv, 2, hlc_from_ms(fx.clock_ms + 11_000), text(fx.general, "hi"));
    let mut pending = PendingBuffer::new();
    assert_eq!(pending.ingest(&mut fx.state, p2.clone(), NOW).0, Verdict::Gap);
    assert_eq!(pending.ingest(&mut fx.state, p1.clone(), NOW).0, Verdict::Gap);
    let admit = fx.peek(&o, Body::MemberAdmit { user: j.user(), invite_pk: fx.invite, from_seq: 1 });
    let (v, out) = pending.ingest(&mut fx.state, admit.clone(), NOW);
    assert_eq!(v, Verdict::Accept);
    let ids: Vec<EventId> = out.iter().map(|(e, _)| e.id).collect();
    assert_eq!(ids, vec![admit.id, p1.id, p2.id]);
    assert_eq!(out[2].1, Change::Message { id: p2.id, channel: fx.general });
    // stale and rejected events are not buffered
    assert_eq!(pending.ingest(&mut fx.state, admit, NOW).0, Verdict::Stale);
    let bad = raw(&j, fx.conv, 3, hlc_from_ms(fx.clock_ms + 12_000), text(fx.general, ""));
    assert!(is_reject(&pending.ingest(&mut fx.state, bad, NOW).0));
    assert!(pending.is_empty());
}

#[test]
fn verdict_helpers() {
    assert!(Verdict::Accept.is_accept());
    assert!(!Verdict::Gap.is_accept());
    assert!(Verdict::Gap.should_buffer() && Verdict::Future.should_buffer());
    assert!(!Verdict::Stale.should_buffer() && !Verdict::Reject(String::new()).should_buffer());
}

#[test]
fn short_code_invites_owner_only_newest_first() {
    use crate::code::marker_max_uses;
    let mut fx = Fx::new();
    let o = fx.owner.clone();
    let a = fx.member("a");
    let (p1, p2, p3) = ([61u8; 32], [62u8; 32], [63u8; 32]);
    fx.ok(&o, Body::InviteCreate { invite_pk: p1, expires_ms: NEVER, max_uses: marker_max_uses(1) });
    fx.ok(&o, Body::InviteCreate { invite_pk: p2, expires_ms: NEVER, max_uses: marker_max_uses(2) });
    // A member's flagged invite and an expiring one never count as the server's code.
    fx.ok(&a, Body::InviteCreate { invite_pk: p3, expires_ms: NEVER, max_uses: marker_max_uses(3) });
    fx.ok(&o, Body::InviteCreate { invite_pk: [64; 32], expires_ms: NOW + 1000, max_uses: marker_max_uses(4) });
    // Plain invites carry no code.
    fx.ok(&o, Body::InviteCreate { invite_pk: [65; 32], expires_ms: NEVER, max_uses: 0 });
    assert_eq!(fx.state.short_code_invites(), vec![(2, p2), (1, p1)]);
    // Rotation: the revoked one drops out.
    fx.ok(&o, Body::InviteRevoke { invite_pk: p2 });
    assert_eq!(fx.state.short_code_invites(), vec![(1, p1)]);
    // A flagged invite never caps uses in practice.
    assert!(fx.state.invite_status(&p1, NOW).is_ok());
}
