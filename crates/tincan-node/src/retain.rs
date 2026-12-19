//! File retention: the node keeps a copy of every attachment, avatar and server icon of the
//! servers it hosts, so members can download them while the uploader is offline.
//!
//! Access follows the desktop app's rule (docs/architecture.md "Files and peer text"): a blob
//! is served only to current members of a server it is shared with, and the node shares a
//! blob with a server only when it downloaded it for that server, from a provider that
//! server named (the author of the reference there, or a holder its host listed). A message
//! that only references a hash grants nothing, so a member of one server cannot fetch what
//! the node holds for another server by naming its hash.
//!
//! Shares are kept in kv `node/share/<hex>` (postcard `Vec<ServerId>`) so they survive
//! restarts. Each server's host learns only the blobs shared with that server
//! (`Net::set_announced`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Mutex, RwLock};
use tincan_core::event::{Body, StoredEvent};
use tincan_core::storage::Storage;
use tincan_core::wire::AddrHint;
use tincan_core::{BlobHash, ServerId, UserId};
use tincan_files::{AccessPolicy, BlobKind, FileEvent, Files, TransferState};
use tincan_net::{Announced, Net, NetEvent};
use tokio::sync::broadcast::error::RecvError;

/// kv prefix of the share records.
const SHARE_PREFIX: &str = "node/share/";
/// Messages read per page in a history scan.
const SCAN_PAGE: usize = 500;
/// How often blobs that could not be fetched are tried again (holders come and go).
const RETRY_EVERY: Duration = Duration::from_secs(120);
/// Most blobs waiting to be fetched (the oldest wants are dropped past this; a later scan
/// finds them again).
const MAX_WANTED: usize = 20_000;

/// Who may fetch what from this node. Read on the provider's event loop: no IO.
#[derive(Default)]
pub struct Access {
    /// Current members per server I am in.
    members: HashMap<ServerId, HashSet<UserId>>,
    /// Servers each held blob is shared with.
    shares: HashMap<BlobHash, HashSet<ServerId>>,
}

/// The `AccessPolicy` over [`Access`].
pub struct Policy(pub Arc<RwLock<Access>>);

impl AccessPolicy for Policy {
    fn allow(&self, peer: &UserId) -> bool { self.0.read().members.values().any(|m| m.contains(peer)) }

    fn allow_blob(&self, peer: &UserId, hash: &BlobHash) -> bool {
        let a = self.0.read();
        a.shares.get(hash).is_some_and(|servers| servers.iter().any(|s| a.members.get(s).is_some_and(|m| m.contains(peer))))
    }
}

/// A blob some server references that this node wants a copy of.
#[derive(Clone, Debug)]
struct Want {
    kind: BlobKind,
    /// Servers that reference it, with the authors of their references.
    refs: HashMap<ServerId, HashSet<UserId>>,
}

/// The retention worker.
pub struct Retain {
    net: Net,
    files: Files,
    storage: Arc<dyn Storage>,
    access: Arc<RwLock<Access>>,
    wanted: Mutex<HashMap<BlobHash, Want>>,
    /// For downloads in flight: the servers that named the providers it was started with.
    fetching: Mutex<HashMap<BlobHash, HashSet<ServerId>>>,
    keep_files: bool,
}

/// Blobs an event references, with their kind.
pub fn refs_of(ev: &StoredEvent) -> Vec<(BlobHash, BlobKind, u64)> {
    match &ev.event.body {
        Body::Message { attachments, .. } => attachments.iter().map(|a| (a.hash, BlobKind::Attachment, a.size)).collect(),
        Body::ProfileImage { image: Some(i) } | Body::ServerIcon { image: Some(i) } => vec![(i.hash, BlobKind::Image, i.size)],
        _ => Vec::new(),
    }
}

fn share_key(hash: &BlobHash) -> String { format!("{SHARE_PREFIX}{}", hash.to_hex()) }

impl Retain {
    /// Load the share records and start with no members (fails closed until `refresh`).
    pub fn new(net: Net, files: Files, storage: Arc<dyn Storage>, access: Arc<RwLock<Access>>, keep_files: bool) -> Arc<Self> {
        Arc::new(Self { net, files, storage, access, wanted: Mutex::new(HashMap::new()), fetching: Mutex::new(HashMap::new()), keep_files })
    }

    /// Load the persisted shares of the blobs the store holds.
    pub fn load_shares(storage: &dyn Storage, files: &Files, access: &RwLock<Access>) {
        let mut a = access.write();
        for h in files.complete_hashes() {
            if let Ok(Some(bytes)) = storage.get_kv(&share_key(&h))
                && let Ok(servers) = postcard::from_bytes::<Vec<ServerId>>(&bytes)
            {
                a.shares.insert(h, servers.into_iter().collect());
            }
        }
    }

    /// Recompute who is a member of which server, and tell each host what I hold for it.
    pub fn refresh(&self) {
        let mut members = HashMap::new();
        for s in self.net.servers_joined() {
            if let Some(st) = self.net.conv_state(&s) {
                members.insert(s, st.members.keys().copied().filter(|u| st.is_member(u)).collect::<HashSet<UserId>>());
            }
        }
        self.access.write().members = members;
        self.announce();
    }

    fn announce(&self) {
        let held: HashSet<BlobHash> = self.files.complete_hashes().into_iter().collect();
        let mut per: HashMap<ServerId, Announced> = HashMap::new();
        {
            let a = self.access.read();
            for (h, servers) in &a.shares {
                if !held.contains(h) {
                    continue;
                }
                for s in servers {
                    if a.members.contains_key(s) {
                        per.entry(*s).or_default().have.push(*h);
                    }
                }
            }
        }
        self.net.set_announced(per);
    }

    fn share(&self, hash: BlobHash, servers: &HashSet<ServerId>) {
        let list: Vec<ServerId> = {
            let mut a = self.access.write();
            let e = a.shares.entry(hash).or_default();
            e.extend(servers.iter().copied());
            e.iter().copied().collect()
        };
        match postcard::to_stdvec(&list) {
            Ok(bytes) => {
                if let Err(e) = self.storage.set_kv(&share_key(&hash), &bytes) {
                    tracing::warn!(error = %e, "saving a file share failed");
                }
            }
            Err(e) => tracing::warn!(error = %e, "encoding a file share failed"),
        }
    }

    /// Note that `server` references `hash` (by `author`).
    fn want(&self, server: ServerId, author: UserId, hash: BlobHash, kind: BlobKind, size: u64) {
        if !self.keep_files || size > kind.max_size() {
            return;
        }
        let held_for_it = self.files.is_complete(&hash) && self.access.read().shares.get(&hash).is_some_and(|s| s.contains(&server));
        if held_for_it {
            return;
        }
        let mut w = self.wanted.lock();
        if w.len() >= MAX_WANTED && !w.contains_key(&hash) {
            return;
        }
        w.entry(hash).or_insert_with(|| Want { kind, refs: HashMap::new() }).refs.entry(server).or_default().insert(author);
    }

    /// Read a server's whole history for references (at start and after joining).
    pub fn scan(&self, server: ServerId) {
        if !self.keep_files {
            return;
        }
        let Some(st) = self.net.conv_state(&server) else { return };
        for m in st.members.values() {
            if let Some(i) = &m.avatar {
                self.want(server, m.user, i.hash, BlobKind::Image, i.size);
            }
        }
        if let (Some(i), Some(owner)) = (&st.icon, st.owner) {
            self.want(server, owner, i.hash, BlobKind::Image, i.size);
        }
        let mut before = None;
        loop {
            let page = match self.storage.messages(&server, None, before, SCAN_PAGE) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!(error = %e, "reading messages for file retention failed");
                    return;
                }
            };
            let Some(last) = page.last() else { break };
            before = Some((last.event.hlc, last.id));
            for ev in &page {
                if st.deleted.contains(&ev.id) {
                    continue;
                }
                for (h, k, size) in refs_of(ev) {
                    self.want(server, ev.event.author, h, k, size);
                }
            }
            if page.len() < SCAN_PAGE {
                break;
            }
        }
    }

    /// Start downloads for what is wanted and not already in flight.
    pub async fn fetch_wanted(&self) {
        let wanted: Vec<(BlobHash, Want)> = self.wanted.lock().iter().map(|(h, w)| (*h, w.clone())).collect();
        for (hash, want) in wanted {
            if self.files.is_complete(&hash) {
                // Held already, for another server. Like a repost in the desktop app: it is
                // shared with a server that references it only when an author of that
                // reference may already fetch it from me (so naming the hash teaches nobody
                // anything new).
                let policy = Policy(self.access.clone());
                let reposted: HashSet<ServerId> =
                    want.refs.iter().filter(|(_, authors)| authors.iter().any(|a| policy.allow_blob(a, &hash))).map(|(s, _)| *s).collect();
                if !reposted.is_empty() {
                    self.share(hash, &reposted);
                    self.announce();
                }
                // Nothing else to do: it cannot be fetched "again" from a provider.
                self.wanted.lock().remove(&hash);
                continue;
            }
            if let Some(t) = self.files.transfer(hash)
                && matches!(t.state, TransferState::Queued | TransferState::Downloading)
            {
                continue;
            }
            let mut providers: Vec<(UserId, AddrHint)> = Vec::new();
            let mut servers = HashSet::new();
            for (server, authors) in &want.refs {
                if !self.access.read().members.contains_key(server) {
                    continue;
                }
                servers.insert(*server);
                for a in authors {
                    if *a != self.net.me() {
                        let hint = self.net.roster(server).and_then(|r| r.online.iter().find(|e| e.user == *a).map(|e| e.addr.clone())).unwrap_or_default();
                        providers.push((*a, hint));
                    }
                }
                for p in self.net.who_has(server, hash).await {
                    if !providers.iter().any(|(u, _)| *u == p.0) {
                        providers.push(p);
                    }
                }
            }
            if servers.is_empty() {
                self.wanted.lock().remove(&hash);
                continue;
            }
            if providers.is_empty() {
                continue;
            }
            self.fetching.lock().entry(hash).or_default().extend(servers);
            self.files.download(hash, want.kind, providers);
        }
    }

    fn completed(&self, hash: BlobHash, from: Option<UserId>) {
        let servers = self.fetching.lock().remove(&hash);
        let Some(servers) = servers else { return };
        // Shared only with the servers that named the provider that delivered it.
        // (A provider is named by a server when it authored a reference there or its host
        // listed it as a holder; both are members of that server.)
        let Some(p) = from else { return };
        let named: HashSet<ServerId> = {
            let a = self.access.read();
            servers.into_iter().filter(|s| a.members.get(s).is_some_and(|m| m.contains(&p))).collect()
        };
        if named.is_empty() {
            return;
        }
        self.share(hash, &named);
        if let Some(w) = self.wanted.lock().get_mut(&hash) {
            w.refs.retain(|s, _| !named.contains(s));
        }
        self.wanted.lock().retain(|_, w| !w.refs.is_empty());
        tracing::debug!(hash = %hash.to_hex(), servers = named.len(), "kept a copy");
        self.announce();
    }

    /// Run the worker: follow history and membership changes, retry what is missing.
    pub async fn run(self: Arc<Self>) {
        let mut net_rx = self.net.subscribe();
        let mut file_rx = self.files.subscribe();
        self.refresh();
        for s in self.net.servers_joined() {
            self.scan(s);
        }
        self.fetch_wanted().await;
        let mut retry = tokio::time::interval(RETRY_EVERY);
        retry.tick().await;
        loop {
            tokio::select! {
                ev = net_rx.recv() => match ev {
                    Ok(NetEvent::EventAdded { conv, event, change }) => {
                        let is_server = self.net.servers_joined().contains(&conv);
                        if !is_server {
                            continue;
                        }
                        if !matches!(change, tincan_core::state::Change::Nothing) && event.event.body.is_state() {
                            self.refresh();
                        }
                        let refs = refs_of(&event);
                        if !refs.is_empty() {
                            for (h, k, size) in refs {
                                self.want(conv, event.event.author, h, k, size);
                            }
                            self.fetch_wanted().await;
                        }
                    }
                    Ok(NetEvent::Joined { server }) => {
                        self.refresh();
                        self.scan(server);
                        self.fetch_wanted().await;
                    }
                    Ok(NetEvent::Left { .. } | NetEvent::Removed { .. }) => self.refresh(),
                    Ok(NetEvent::ConnectionChanged { .. }) => self.announce(),
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => {
                        // Missed events: rescan everything (bounded by the history size).
                        self.refresh();
                        for s in self.net.servers_joined() {
                            self.scan(s);
                        }
                    }
                    Err(RecvError::Closed) => break,
                },
                ev = file_rx.recv() => match ev {
                    Ok(FileEvent::Completed { hash, from, .. }) => self.completed(hash, from),
                    Ok(FileEvent::Transfer(_)) => {}
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
                _ = retry.tick() => {
                    self.refresh();
                    self.fetch_wanted().await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_serves_only_members_of_sharing_servers() {
        let s1 = tincan_core::ConvId([1; 32]);
        let s2 = tincan_core::ConvId([2; 32]);
        let alice = UserId([10; 32]);
        let bob = UserId([11; 32]);
        let h = BlobHash([5; 32]);
        let access = Arc::new(RwLock::new(Access::default()));
        {
            let mut a = access.write();
            a.members.insert(s1, [alice].into_iter().collect());
            a.members.insert(s2, [bob].into_iter().collect());
            a.shares.insert(h, [s1].into_iter().collect());
        }
        let p = Policy(access);
        assert!(p.allow(&alice));
        assert!(p.allow(&bob));
        assert!(!p.allow(&UserId([12; 32])));
        assert!(p.allow_blob(&alice, &h));
        // Bob is in another server: naming the hash there grants nothing.
        assert!(!p.allow_blob(&bob, &h));
        assert!(!p.allow_blob(&alice, &BlobHash([6; 32])));
    }
}
