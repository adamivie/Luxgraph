//! The notification hub (01 §10.4, §10.7, §10.9): connected clients and their subscriptions,
//! fan-out of [`Outbound`] messages, the patch history ring for resume, and the cache of
//! state-like topics delivered on `sub.add`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use lux_commands::AnyId as Ulid;
use lux_commands::{ClientId, DocPatch, DocPath};
use lux_core::DocRev;
use lux_core::rt::event::ClientKind;
use serde::Serialize;

use crate::auth::RoleGrant;
use crate::control::{Outbound, ReadbackSnapshot, ShowInfo, StreamSpec};
use crate::error::LuxError;
use crate::metrics::Metrics;
use crate::outbox::{Outbox, Pushed};
use crate::proto::{
    ClientErrorMsg, CtlSlotsMsg, Delivery, DiagMsg, DocResetMsg, EngineStatus, Health,
    HealthStatus, HistoryChangedMsg, LiveStateMsg, LuxErrorData, SubAddParams, Topic,
    TransportSnap,
};
use crate::rpc::notification_text;

/// First connection id handed to WebSocket clients (1 is the REST pseudo-client).
pub const FIRST_CLIENT_ID: u32 = 2;
/// The pseudo-client REST requests are issued as.
pub const REST_CLIENT: ClientId = ClientId(1);

/// Hub limits.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct HubConfig {
    /// Patch ring: max patches kept for resume.
    pub ring_patches: usize,
    /// Patch ring: max serialized bytes kept for resume.
    pub ring_bytes: usize,
    /// How long a disconnected session can be resumed.
    pub session_keep: Duration,
    /// Max subscriptions per client.
    pub max_subs: u32,
    /// Minimum interval between patch fan-outs (coalescing, ≤ 60/s).
    pub patch_interval: Duration,
    /// The engine booted in safe mode. Until its first `engine.status` is cached, health is
    /// derived from this instead of defaulting to `ok`, so a probe that lands between the
    /// runtime file appearing and the first status never misreports a safe-mode engine.
    pub boot_safe_mode: bool,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            ring_patches: 2000,
            ring_bytes: 16 << 20,
            session_keep: Duration::from_secs(60),
            max_subs: 64,
            patch_interval: Duration::from_millis(16),
            boot_safe_mode: false,
        }
    }
}

/// One subscription.
#[derive(Clone, Debug, PartialEq)]
pub struct Sub {
    /// Id (per client).
    pub id: u32,
    /// Topic.
    pub topic: Topic,
    /// Path prefixes (`doc.patch` only); empty = everything.
    pub prefixes: Vec<DocPath>,
    /// Requested rate (latest-wins topics).
    pub rate_hz: Option<f32>,
}

/// An open stream, kept so a resumed session can reopen it with the same id.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenStream {
    /// Id.
    pub stream_id: u16,
    /// Spec as requested.
    pub spec: StreamSpec,
}

#[derive(Debug, Default)]
struct ClientState {
    subs: Vec<Sub>,
    next_sub: u32,
    streams: Vec<OpenStream>,
    last_client_error: HashMap<String, Instant>,
    /// `session.set {name}` (kept across a resume).
    name: Option<String>,
    /// The hello's `client.name`, the last fallback of the display name.
    user: Option<String>,
}

/// Longest display name `session.set {name}` accepts, in characters.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// Validates a `session.set {name}`: trimmed, 1..=64 characters, no control characters.
///
/// # Errors
/// `InvalidParams` with `path: "name"`.
pub fn validate_display_name(name: &str) -> Result<String, LuxError> {
    let t = name.trim();
    let n = t.chars().count();
    let bad = |message: String| LuxError::InvalidParams {
        message,
        path: Some("name".to_owned()),
    };
    if n == 0 {
        return Err(bad("the name must not be empty".to_owned()));
    }
    if n > MAX_DISPLAY_NAME_CHARS {
        return Err(bad(format!(
            "the name has {n} characters; at most {MAX_DISPLAY_NAME_CHARS} are allowed"
        )));
    }
    if t.chars().any(char::is_control) {
        return Err(bad(
            "the name must not contain control characters".to_owned()
        ));
    }
    Ok(t.to_owned())
}

/// A connected client.
#[derive(Debug)]
pub struct ClientEntry {
    /// Connection id.
    pub id: ClientId,
    /// Kind.
    pub kind: ClientKind,
    /// Session id (for resume).
    pub session: Ulid,
    /// Permissions.
    pub grant: Arc<RoleGrant>,
    /// Send queues.
    pub outbox: Arc<Outbox>,
    state: Mutex<ClientState>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every critical section here is a plain container update; a panic inside one cannot
    // leave a broken invariant, so poisoning is ignored.
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ClientEntry {
    /// Subscriptions (copy).
    #[must_use]
    pub fn subs(&self) -> Vec<Sub> {
        lock(&self.state).subs.clone()
    }

    /// Open streams (copy).
    #[must_use]
    pub fn streams(&self) -> Vec<OpenStream> {
        lock(&self.state).streams.clone()
    }

    /// Remember an opened stream.
    pub fn add_stream(&self, s: OpenStream) {
        let mut st = lock(&self.state);
        st.streams.retain(|o| o.stream_id != s.stream_id);
        st.streams.push(s);
    }

    /// Records the hello's `client.name` (the display name's last fallback).
    pub fn set_user(&self, user: Option<String>) {
        lock(&self.state).user = user.filter(|u| !u.trim().is_empty());
    }

    /// Display name: `session.set {name}`, else the token's or pairing's name, else the
    /// hello's `client.name`, else `client {id}`.
    #[must_use]
    pub fn display_name(&self) -> String {
        let st = lock(&self.state);
        st.name
            .clone()
            .or_else(|| self.grant.label.as_deref().map(str::to_owned))
            .or_else(|| st.user.clone())
            .unwrap_or_else(|| format!("client {}", self.id.0))
    }

    /// Forget a stream.
    pub fn remove_stream(&self, stream_id: u16) -> Option<OpenStream> {
        let mut st = lock(&self.state);
        let i = st.streams.iter().position(|o| o.stream_id == stream_id)?;
        Some(st.streams.remove(i))
    }

    /// Update a stream's params (for resume).
    pub fn update_stream(
        &self,
        stream_id: u16,
        rate_hz: Option<f32>,
        params: Option<serde_json::Value>,
    ) {
        let mut st = lock(&self.state);
        if let Some(s) = st.streams.iter_mut().find(|o| o.stream_id == stream_id) {
            if let Some(r) = rate_hz {
                s.spec.rate_hz = r;
            }
            if let Some(p) = params {
                s.spec.params = p;
            }
        }
    }

    fn subscribed(&self, topic: Topic) -> bool {
        topic.always_delivered() || lock(&self.state).subs.iter().any(|s| s.topic == topic)
    }

    /// `None` if not subscribed to patches; `Some(empty)` for everything; else the prefixes.
    fn patch_prefixes(&self) -> Option<Vec<DocPath>> {
        let st = lock(&self.state);
        let mut any = false;
        let mut out = Vec::new();
        for s in st.subs.iter().filter(|s| s.topic == Topic::DocPatch) {
            if s.prefixes.is_empty() {
                return Some(Vec::new());
            }
            any = true;
            out.extend(s.prefixes.iter().cloned());
        }
        any.then_some(out)
    }
}

#[derive(Debug)]
struct Detached {
    id: ClientId,
    kind: ClientKind,
    state: ClientState,
    expires: Instant,
}

#[derive(Debug, Default)]
struct PatchRing {
    patches: VecDeque<(Arc<DocPatch>, usize)>,
    bytes: usize,
    /// Rev after the newest patch (or the rev of the last reset).
    head: DocRev,
}

impl PatchRing {
    fn push(&mut self, p: Arc<DocPatch>, size: usize, cfg: &HubConfig) {
        self.head = p.rev;
        self.bytes += size;
        self.patches.push_back((p, size));
        while self.patches.len() > cfg.ring_patches || self.bytes > cfg.ring_bytes {
            if let Some((_, s)) = self.patches.pop_front() {
                self.bytes -= s;
            } else {
                break;
            }
        }
    }

    fn reset(&mut self, rev: DocRev) {
        self.patches.clear();
        self.bytes = 0;
        self.head = rev;
    }

    /// Patches after `rev`, or `None` if the ring does not reach back that far.
    fn since(&self, rev: DocRev) -> Option<Vec<Arc<DocPatch>>> {
        if rev == self.head {
            return Some(Vec::new());
        }
        if rev > self.head {
            return None;
        }
        let first = self.patches.iter().position(|(p, _)| p.base_rev == rev)?;
        Some(
            self.patches
                .iter()
                .skip(first)
                .map(|(p, _)| p.clone())
                .collect(),
        )
    }
}

#[derive(Debug, Default)]
struct Cache {
    status: Option<Arc<EngineStatus>>,
    show: Option<Arc<ShowInfo>>,
    diag: Option<String>,
    history: Option<String>,
    live_state: Option<LiveStateMsg>,
    meters: Option<Arc<crate::proto::MetersMsg>>,
    devices: Option<String>,
}

#[derive(Debug, Default)]
struct HubState {
    clients: HashMap<ClientId, Arc<ClientEntry>>,
    detached: HashMap<Ulid, Detached>,
    ring: PatchRing,
    cache: Cache,
    /// Engaged show lock (`sys.config.set {show_lock}`), merged into `engine.status`.
    show_lock: Option<crate::proto::ShowLockInfo>,
    /// Latest `presence.set` of every connected client.
    presence: std::collections::BTreeMap<u32, crate::proto::PresenceEntry>,
    /// Ids of detached sessions that expired (or were replaced by a failed resume) and
    /// not yet reported by [`Hub::expire_sessions`].
    expired: Vec<ClientId>,
}

impl HubState {
    /// Drops detached sessions whose keep window has passed, remembering their ids.
    fn prune_detached(&mut self, now: Instant) {
        let expired = &mut self.expired;
        self.detached.retain(|_, d| {
            let keep = d.expires > now;
            if !keep {
                expired.push(d.id);
            }
            keep
        });
    }
}

fn presence_text(
    presence: &std::collections::BTreeMap<u32, crate::proto::PresenceEntry>,
) -> String {
    note(
        Topic::Presence,
        &crate::proto::PresenceMsg {
            clients: presence.values().cloned().collect(),
        },
    )
}

/// Milliseconds since the Unix epoch (0 if the clock is before it).
#[must_use]
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Result of [`Hub::attach`].
#[derive(Debug)]
pub struct Attached {
    /// The entry.
    pub client: Arc<ClientEntry>,
    /// `Some(true)` resumed, `Some(false)` resume requested but impossible, `None` fresh.
    pub resumed: Option<bool>,
    /// Streams to reopen (resume only).
    pub streams: Vec<OpenStream>,
}

/// The hub.
#[derive(Debug)]
pub struct Hub {
    state: Mutex<HubState>,
    next_client: AtomicU32,
    /// Mirror of the ring head, readable without the state lock.
    head: AtomicU64,
    config: HubConfig,
    metrics: Arc<Metrics>,
    started: Instant,
}

fn note<T: Serialize>(topic: Topic, payload: &T) -> String {
    notification_text(topic.method(), payload)
}

fn reset_text(rev: DocRev, reason: &str) -> String {
    note(
        Topic::DocReset,
        &DocResetMsg {
            rev: rev.0,
            reason: reason.to_owned(),
        },
    )
}

fn strip_seq(p: &DocPatch) -> DocPatch {
    let mut q = p.clone();
    q.origin.seq = None;
    q
}

impl Hub {
    /// A new hub.
    #[must_use]
    pub fn new(config: HubConfig, metrics: Arc<Metrics>) -> Self {
        Self {
            state: Mutex::new(HubState::default()),
            next_client: AtomicU32::new(FIRST_CLIENT_ID),
            head: AtomicU64::new(0),
            config,
            metrics,
            started: Instant::now(),
        }
    }

    /// Configuration.
    #[must_use]
    pub const fn config(&self) -> &HubConfig {
        &self.config
    }

    /// Set the rev the patch ring starts from (server start).
    pub fn set_initial_rev(&self, rev: DocRev) {
        lock(&self.state).ring.reset(rev);
        self.head.store(rev.0, Ordering::Relaxed);
    }

    /// Register a connection after a successful hello, resuming `resume` if possible.
    pub fn attach(
        &self,
        kind: ClientKind,
        grant: Arc<RoleGrant>,
        outbox: Arc<Outbox>,
        resume: Option<(Ulid, DocRev)>,
    ) -> Attached {
        let mut st = lock(&self.state);
        let now = Instant::now();
        st.prune_detached(now);
        if let Some((session, rev)) = resume {
            let replay = st.ring.since(rev);
            let detached = st.detached.remove(&session);
            let d = match (replay, detached) {
                (Some(replay), Some(d)) if d.kind == kind && !st.clients.contains_key(&d.id) => {
                    Some((replay, d))
                }
                (_, Some(d)) => {
                    // The session cannot be resumed (the ring no longer reaches its rev, or
                    // the hello does not match it): it is gone for good.
                    st.expired.push(d.id);
                    None
                }
                (_, None) => None,
            };
            if let Some((replay, d)) = d {
                let streams = d.state.streams.clone();
                let entry = Arc::new(ClientEntry {
                    id: d.id,
                    kind,
                    session,
                    grant,
                    outbox,
                    state: Mutex::new(d.state),
                });
                for p in replay {
                    self.deliver_patch(&entry, &p, None);
                }
                st.clients.insert(entry.id, entry.clone());
                self.metrics
                    .clients
                    .store(st.clients.len() as u64, Ordering::Relaxed);
                return Attached {
                    client: entry,
                    resumed: Some(true),
                    streams,
                };
            }
        }
        let id = ClientId(self.next_client.fetch_add(1, Ordering::Relaxed));
        let entry = Arc::new(ClientEntry {
            id,
            kind,
            session: new_session_id(),
            grant,
            outbox,
            state: Mutex::new(ClientState::default()),
        });
        st.clients.insert(id, entry.clone());
        self.metrics
            .clients
            .store(st.clients.len() as u64, Ordering::Relaxed);
        Attached {
            client: entry,
            resumed: resume.map(|_| false),
            streams: Vec::new(),
        }
    }

    /// Connection closed: keep the session for resume.
    pub fn detach(&self, id: ClientId) {
        let mut st = lock(&self.state);
        let had_presence = st.presence.remove(&id.0).is_some();
        let presence = had_presence.then(|| presence_text(&st.presence));
        if let Some(c) = st.clients.remove(&id) {
            let state = std::mem::take(&mut *lock(&c.state));
            st.detached.insert(
                c.session,
                Detached {
                    id,
                    kind: c.kind,
                    state,
                    expires: Instant::now() + self.config.session_keep,
                },
            );
        }
        self.metrics
            .clients
            .store(st.clients.len() as u64, Ordering::Relaxed);
        drop(st);
        if let Some(text) = presence {
            self.broadcast(Topic::Presence, &text);
        }
    }

    /// Engages (`Some`) or releases (`None`) the show lock and republishes `engine.status`.
    pub fn set_show_lock(&self, lock_info: Option<crate::proto::ShowLockInfo>) {
        let status = {
            let mut st = lock(&self.state);
            st.show_lock = lock_info.clone();
            st.cache.status.as_ref().map(|s| {
                let mut s = EngineStatus::clone(s);
                s.show_lock = lock_info;
                Arc::new(s)
            })
        };
        if let Some(s) = status {
            let text = note(Topic::EngineStatus, s.as_ref());
            lock(&self.state).cache.status = Some(s);
            self.broadcast(Topic::EngineStatus, &text);
        }
    }

    /// The engaged show lock.
    #[must_use]
    pub fn show_lock(&self) -> Option<crate::proto::ShowLockInfo> {
        lock(&self.state).show_lock.clone()
    }

    /// `Err(ShowLocked)` while the show lock is engaged and `grant` lacks the `show_lock`
    /// permission (01 §14.4: only admins edit a locked show).
    ///
    /// # Errors
    /// [`LuxError::ShowLocked`].
    pub fn check_show_lock(&self, grant: &RoleGrant) -> Result<(), LuxError> {
        if lock(&self.state).show_lock.is_some()
            && !grant.allows(crate::auth::Permission::SHOW_LOCK)
        {
            return Err(LuxError::ShowLocked);
        }
        Ok(())
    }

    /// `status` with the hub's show lock.
    fn with_show_lock(&self, s: Arc<EngineStatus>) -> Arc<EngineStatus> {
        let lock_info = lock(&self.state).show_lock.clone();
        if s.show_lock == lock_info {
            return s;
        }
        let mut s = EngineStatus::clone(&s);
        s.show_lock = lock_info;
        Arc::new(s)
    }

    /// `session.set {name}`: validates and stores the display name; a client with presence
    /// has its entry renamed and the snapshot re-broadcast.
    ///
    /// # Errors
    /// `InvalidParams` (see [`validate_display_name`]).
    pub fn set_name(&self, client: &ClientEntry, name: &str) -> Result<(), LuxError> {
        let name = validate_display_name(name)?;
        lock(&client.state).name = Some(name.clone());
        let (presence, lock_info) = {
            let mut st = lock(&self.state);
            let mut lock_info = None;
            if let Some(l) = st.show_lock.as_mut().filter(|l| l.by == client.id.0) {
                l.name.clone_from(&name);
                lock_info = Some(l.clone());
            }
            let presence = match st.presence.get_mut(&client.id.0) {
                Some(e) => {
                    e.name = name;
                    Some(presence_text(&st.presence))
                }
                None => None,
            };
            (presence, lock_info)
        };
        if lock_info.is_some() {
            self.set_show_lock(lock_info);
        }
        if let Some(t) = presence {
            self.broadcast(Topic::Presence, &t);
        }
        Ok(())
    }

    /// Display name of a connected client (see [`ClientEntry::display_name`]); `client {id}`
    /// for an unknown one.
    #[must_use]
    pub fn display_name(&self, client: ClientId) -> String {
        let entry = lock(&self.state).clients.get(&client).cloned();
        entry.map_or_else(|| format!("client {}", client.0), |c| c.display_name())
    }

    /// Records one client's presence and fans the snapshot out on `presence`.
    pub fn set_presence(&self, entry: crate::proto::PresenceEntry) {
        let text = {
            let mut st = lock(&self.state);
            st.presence.insert(entry.client, entry);
            presence_text(&st.presence)
        };
        self.broadcast(Topic::Presence, &text);
    }

    /// Connected clients.
    #[must_use]
    pub fn client_count(&self) -> usize {
        lock(&self.state).clients.len()
    }

    /// Every connected client (for shutdown).
    #[must_use]
    pub fn clients(&self) -> Vec<Arc<ClientEntry>> {
        lock(&self.state).clients.values().cloned().collect()
    }

    /// `sub.add`.
    ///
    /// # Errors
    /// `InvalidParams` for bad prefixes or too many subscriptions.
    pub fn subscribe(&self, client: &ClientEntry, p: SubAddParams) -> Result<u32, LuxError> {
        let prefixes = p
            .filter
            .map(|f| {
                f.prefixes
                    .iter()
                    .map(|s| DocPath::parse(s).map_err(LuxError::invalid_params))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let id = {
            let mut st = lock(&client.state);
            if st.subs.len() >= self.config.max_subs as usize {
                return Err(LuxError::InvalidParams {
                    message: format!("at most {} subscriptions", self.config.max_subs),
                    path: None,
                });
            }
            st.next_sub += 1;
            let id = st.next_sub;
            st.subs.push(Sub {
                id,
                topic: p.topic,
                prefixes,
                rate_hz: p.rate_hz,
            });
            id
        };
        self.send_current(client, p.topic);
        Ok(id)
    }

    /// `sub.remove`.
    ///
    /// # Errors
    /// `NotFound`.
    pub fn unsubscribe(&self, client: &ClientEntry, sub: u32) -> Result<(), LuxError> {
        let mut st = lock(&client.state);
        let n = st.subs.len();
        st.subs.retain(|s| s.id != sub);
        if st.subs.len() == n {
            return Err(LuxError::NotFound {
                what: "subscription".to_owned(),
                id: sub.to_string(),
            });
        }
        Ok(())
    }

    /// Deliver the cached value of a state-like topic to one client (after `sub.add`).
    fn send_current(&self, client: &ClientEntry, topic: Topic) {
        let st = lock(&self.state);
        let c = &st.cache;
        let text = match topic {
            Topic::Diag => c.diag.clone(),
            Topic::HistoryChanged => c.history.clone(),
            Topic::EngineStatus => c.status.as_ref().map(|s| note(topic, s.as_ref())),
            Topic::Health => c.status.as_ref().map(|s| note(topic, &self.health(s))),
            Topic::LiveState => c.live_state.as_ref().map(|s| note(topic, s)),
            Topic::Devices => c.devices.clone(),
            Topic::Presence => Some(presence_text(&st.presence)),
            Topic::CtlSlots | Topic::StageLayout | Topic::TelemetryLayout => {
                c.show.as_ref().and_then(|s| show_text(topic, s))
            }
            _ => None,
        };
        drop(st);
        if let Some(t) = text {
            self.push(client, topic, t);
        }
    }

    /// Current cached status.
    #[must_use]
    pub fn status(&self) -> Option<Arc<EngineStatus>> {
        lock(&self.state).cache.status.clone()
    }

    /// Health derived from the cached status.
    #[must_use]
    pub fn current_health(&self) -> Health {
        let st = lock(&self.state);
        st.cache.status.as_ref().map_or_else(
            || Health {
                status: if self.config.boot_safe_mode {
                    HealthStatus::SafeMode
                } else {
                    HealthStatus::Ok
                },
                uptime_s: self.started.elapsed().as_secs(),
                issues: Vec::new(),
            },
            |s| self.health(s),
        )
    }

    fn health(&self, s: &EngineStatus) -> Health {
        let status = if s.safe_mode.is_some() {
            HealthStatus::SafeMode
        } else if s.render_stalled {
            HealthStatus::Degraded
        } else {
            HealthStatus::Ok
        };
        Health {
            status,
            uptime_s: self.started.elapsed().as_secs(),
            issues: s.health_issues.clone(),
        }
    }

    /// Latest cached diag notification payload (JSON text).
    #[must_use]
    pub fn diag_text(&self) -> Option<String> {
        lock(&self.state).cache.diag.clone()
    }

    fn push(&self, c: &ClientEntry, topic: Topic, text: String) {
        match topic.delivery() {
            Delivery::Reliable => {
                let rev = DocRev(self.head.load(Ordering::Relaxed));
                if c.outbox.push_reliable(text, || reset_text(rev, "lag")) == Pushed::Lagging {
                    self.metrics.lag_resets.fetch_add(1, Ordering::Relaxed);
                }
            }
            Delivery::LatestWins => c.outbox.push_latest(topic, text),
            Delivery::Lossy => c.outbox.push_lossy(text),
        }
    }

    fn broadcast(&self, topic: Topic, text: &str) {
        for c in self.clients() {
            if c.subscribed(topic) {
                self.push(&c, topic, text.to_owned());
            }
        }
    }

    /// Deliver one patch to one client. `pre` carries the pre-serialized unfiltered texts
    /// (with seq, without seq).
    fn deliver_patch(&self, c: &ClientEntry, p: &DocPatch, pre: Option<(&str, &str)>) {
        let Some(prefixes) = c.patch_prefixes() else {
            return;
        };
        if c.outbox.is_lagging() {
            return;
        }
        let own = p.origin.client == c.id;
        let text = if prefixes.is_empty() {
            match (pre, own) {
                (Some((with, _)), true) => with.to_owned(),
                (Some((_, without)), false) => without.to_owned(),
                (None, true) => note(Topic::DocPatch, p),
                (None, false) => note(Topic::DocPatch, &strip_seq(p)),
            }
        } else {
            let mut f = p.filtered(&prefixes);
            if f.ops.is_empty() && !own {
                return;
            }
            if !own {
                f.origin.seq = None;
            }
            note(Topic::DocPatch, &f)
        };
        self.push(c, Topic::DocPatch, text);
    }

    /// Record patches in the resume ring, coalesce them (≤ 60/s, 01 §10.4) and fan them out.
    pub fn publish_patches(&self, originals: &[Arc<DocPatch>]) {
        let sizes: Vec<usize> = originals
            .iter()
            .map(|p| serde_json::to_vec(p.as_ref()).map_or(0, |v| v.len()))
            .collect();
        {
            let mut st = lock(&self.state);
            for (p, size) in originals.iter().zip(&sizes) {
                st.ring.push(p.clone(), *size, &self.config);
            }
            self.head.store(st.ring.head.0, Ordering::Relaxed);
        }
        let clients = self.clients();
        for p in coalesce(originals, &sizes) {
            let with = note(Topic::DocPatch, &p);
            let without = note(Topic::DocPatch, &strip_seq(&p));
            for c in &clients {
                self.deliver_patch(c, &p, Some((&with, &without)));
            }
            self.metrics.patches.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Handle one non-patch [`Outbound`] message.
    pub fn publish(&self, msg: Outbound) {
        match msg {
            Outbound::Patch(p) => self.publish_patches(&[p]),
            Outbound::DocReset { rev, reason } => {
                lock(&self.state).ring.reset(rev);
                self.head.store(rev.0, Ordering::Relaxed);
                let text = reset_text(rev, reason);
                for c in self.clients() {
                    if c.subscribed(Topic::DocPatch) || c.subscribed(Topic::DocReset) {
                        c.outbox.push_control(text.clone());
                    }
                }
            }
            Outbound::HistoryChanged {
                can_undo,
                can_redo,
                top_label,
                top_origin,
            } => {
                let msg = HistoryChangedMsg {
                    can_undo,
                    can_redo,
                    top_label,
                    top_origin: top_origin.and_then(|o| {
                        serde_json::to_value(o)
                            .ok()
                            .and_then(|v| serde_json::from_value(v).ok())
                    }),
                };
                let text = note(Topic::HistoryChanged, &msg);
                lock(&self.state).cache.history = Some(text.clone());
                self.broadcast(Topic::HistoryChanged, &text);
            }
            Outbound::Diag {
                epoch,
                rev,
                diagnostics,
            } => {
                let msg = DiagMsg {
                    epoch: epoch.0,
                    rev: rev.0,
                    diagnostics: diagnostics
                        .iter()
                        .filter_map(|d| {
                            serde_json::to_value(d)
                                .ok()
                                .and_then(|v| serde_json::from_value(v).ok())
                        })
                        .collect(),
                };
                let text = note(Topic::Diag, &msg);
                lock(&self.state).cache.diag = Some(text.clone());
                self.broadcast(Topic::Diag, &text);
            }
            Outbound::ShowInstalled(info) => {
                lock(&self.state).cache.show = Some(info.clone());
                for topic in [Topic::CtlSlots, Topic::StageLayout, Topic::TelemetryLayout] {
                    if let Some(t) = show_text(topic, &info) {
                        self.broadcast(topic, &t);
                    }
                }
            }
            Outbound::Status(s) => {
                let s = self.with_show_lock(s);
                let health = note(Topic::Health, &self.health(&s));
                let text = note(Topic::EngineStatus, s.as_ref());
                lock(&self.state).cache.status = Some(s);
                self.broadcast(Topic::EngineStatus, &text);
                self.broadcast(Topic::Health, &health);
            }
            Outbound::Devices(msg) => {
                let text = note(Topic::Devices, msg.as_ref());
                lock(&self.state).cache.devices = Some(text.clone());
                self.broadcast(Topic::Devices, &text);
            }
            Outbound::Saved(report) => {
                let v = serde_json::to_value(&report).unwrap_or_default();
                self.broadcast(Topic::ProjectSaved, &note(Topic::ProjectSaved, &v));
            }
            Outbound::ClientError {
                client,
                method,
                path,
                error,
            } => {
                let Some(c) = lock(&self.state).clients.get(&client).cloned() else {
                    return;
                };
                let key = path.clone().unwrap_or_default();
                let now = Instant::now();
                {
                    let mut st = lock(&c.state);
                    if st
                        .last_client_error
                        .get(&key)
                        .is_some_and(|t| now.duration_since(*t) < Duration::from_secs(1))
                    {
                        return;
                    }
                    st.last_client_error.insert(key, now);
                }
                let data = error
                    .to_rpc()
                    .data
                    .unwrap_or(LuxErrorData(serde_json::Value::Null));
                c.outbox.push_control(notification_text(
                    "client.error",
                    &ClientErrorMsg {
                        method: method.to_owned(),
                        path,
                        error: data,
                    },
                ));
            }
            Outbound::GesturePreempted { client, mut msg } => {
                let c = lock(&self.state).clients.get(&client).cloned();
                if let Some(c) = c {
                    if msg.by_name.is_empty() {
                        msg.by_name = self.display_name(ClientId(msg.by));
                    }
                    c.outbox
                        .push_control(notification_text("gesture.preempted", &msg));
                }
            }
            Outbound::StreamClosed { client, msg } => {
                let c = lock(&self.state).clients.get(&client).cloned();
                if let Some(c) = c
                    && c.remove_stream(msg.stream_id).is_some()
                {
                    c.outbox.drop_stream(msg.stream_id);
                    c.outbox
                        .push_control(notification_text("stream.closed", &msg));
                }
            }
        }
    }

    /// Publish `live.state` from a readback view if it changed (called at ≤ 30 Hz).
    pub fn publish_live_state(&self, rb: &ReadbackSnapshot) {
        if let Some(m) = &rb.meters {
            self.publish_meters(m);
        }
        let live_slots: Vec<u32> = rb
            .live_mask
            .iter()
            .enumerate()
            .flat_map(|(w, bits)| {
                (0..64u32)
                    .filter(move |b| bits & (1u64 << b) != 0)
                    .map(move |b| u32::try_from(w).unwrap_or(u32::MAX).saturating_mul(64) + b)
            })
            .collect();
        let msg = LiveStateMsg {
            epoch: rb.epoch.0,
            transport: TransportSnap {
                playing: rb.transport.playing,
                bpm: rb.transport.bpm,
                beat: rb.transport.beat,
                at_ns: rb.transport.at_ns,
            },
            live_slots,
            session: rb.session.to_vec(),
        };
        {
            let mut st = lock(&self.state);
            if st.cache.live_state.as_ref() == Some(&msg) {
                return;
            }
            st.cache.live_state = Some(msg.clone());
        }
        self.broadcast(Topic::LiveState, &note(Topic::LiveState, &msg));
    }

    /// Publishes `meters` (latest-wins) unless it is the snapshot already published.
    pub fn publish_meters(&self, m: &Arc<crate::proto::MetersMsg>) {
        {
            let mut st = lock(&self.state);
            if st.cache.meters.as_ref().is_some_and(|c| Arc::ptr_eq(c, m)) {
                return;
            }
            st.cache.meters = Some(Arc::clone(m));
        }
        self.broadcast(Topic::Meters, &note(Topic::Meters, m.as_ref()));
    }

    /// Drops expired detached sessions and returns the client ids of every session that is
    /// gone for good since the last call (expired, or replaced by a failed resume), so the
    /// engine can forget their per-client state (dedupe window, session settings).
    pub fn expire_sessions(&self) -> Vec<ClientId> {
        let now = Instant::now();
        let mut st = lock(&self.state);
        st.prune_detached(now);
        std::mem::take(&mut st.expired)
    }

    /// Puts back ids [`Hub::expire_sessions`] returned that could not be handed to the
    /// engine (Control busy); they are returned again by the next call.
    pub fn requeue_expired(&self, ids: impl IntoIterator<Item = ClientId>) {
        lock(&self.state).expired.extend(ids);
    }
}

/// The notification text of a show-derived topic.
#[must_use]
pub fn show_text(topic: Topic, s: &ShowInfo) -> Option<String> {
    match topic {
        Topic::CtlSlots => Some(note(
            topic,
            &CtlSlotsMsg {
                epoch: s.epoch.0,
                slots: s.slots.clone(),
            },
        )),
        Topic::StageLayout => Some(note(topic, &s.stage)),
        Topic::TelemetryLayout => Some(note(topic, &s.telemetry)),
        _ => None,
    }
}

/// A fresh random session id.
#[must_use]
pub fn new_session_id() -> Ulid {
    let mut b = [0u8; 16];
    // Session ids are unguessable bearer-like handles for resume; fall back to the id
    // generator (time + counter) if the OS RNG is unavailable, which only weakens
    // unguessability, and resume still requires a valid token.
    if getrandom::fill(&mut b).is_ok() {
        Ulid::from_u128(u128::from_le_bytes(b))
    } else {
        lux_core::IdGen::new().next()
    }
}

/// Coalescing never grows a patch past this many ops.
pub const MAX_MERGED_OPS: usize = 256;
/// Coalescing never grows a patch past roughly this many serialized bytes.
pub const MAX_MERGED_BYTES: usize = 256 << 10;

/// Coalesce consecutive patches (01 §10.4: ≤ 60/s): contiguous revs from the same origin
/// client are merged, up to [`MAX_MERGED_OPS`] ops / [`MAX_MERGED_BYTES`]; a patch from
/// another client is never merged across. `sizes[i]` is the serialized size of `patches[i]`.
#[must_use]
pub fn coalesce(patches: &[Arc<DocPatch>], sizes: &[usize]) -> Vec<DocPatch> {
    let mut out: Vec<(DocPatch, usize)> = Vec::new();
    for (i, p) in patches.iter().enumerate() {
        let size = sizes.get(i).copied().unwrap_or(MAX_MERGED_BYTES);
        match out.last_mut() {
            Some((last, bytes))
                if last.origin.client == p.origin.client
                    && last.origin.kind == p.origin.kind
                    && p.base_rev == last.rev
                    && !last.filtered
                    && !p.filtered
                    && last.ops.len() + p.ops.len() <= MAX_MERGED_OPS
                    && *bytes + size <= MAX_MERGED_BYTES =>
            {
                let prev = std::mem::replace(last, (**p).clone());
                *last = prev.merge((**p).clone());
                *bytes += size;
            }
            _ => out.push(((**p).clone(), size)),
        }
    }
    out.into_iter().map(|(p, _)| p).collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lux_commands::{PatchOp, PatchOrigin};
    use serde_json::json;

    use super::*;
    use crate::auth::Role;
    use crate::outbox::{OutMsg, OutboxLimits};
    use crate::proto::SubFilter;

    fn patch(base: u64, client: u32, seq: Option<u64>, path: &str) -> Arc<DocPatch> {
        Arc::new(DocPatch {
            rev: DocRev(base + 1),
            base_rev: DocRev(base),
            origin: PatchOrigin {
                client: ClientId(client),
                kind: ClientKind::Studio,
                label: None,
                seq,
            },
            ops: vec![
                serde_json::from_value::<PatchOp>(json!({
                    "op": "replace", "path": path, "value": base
                }))
                .unwrap(),
            ],
            filtered: false,
        })
    }

    fn attach(hub: &Hub) -> Arc<ClientEntry> {
        hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            None,
        )
        .client
    }

    fn texts(c: &ClientEntry) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| c.outbox.try_next())
            .map(|m| match m {
                OutMsg::Text(t) => serde_json::from_str(&t).unwrap(),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn hub() -> Hub {
        Hub::new(HubConfig::default(), Arc::new(Metrics::default()))
    }

    #[test]
    fn seq_only_for_originator_and_prefix_filter() {
        let hub = hub();
        let a = attach(&hub);
        let b = attach(&hub);
        let c = attach(&hub);
        for x in [&a, &b] {
            hub.subscribe(
                x,
                SubAddParams {
                    topic: Topic::DocPatch,
                    filter: None,
                    rate_hz: None,
                },
            )
            .unwrap();
        }
        hub.subscribe(
            &c,
            SubAddParams {
                topic: Topic::DocPatch,
                filter: Some(SubFilter {
                    prefixes: vec!["/stage".into()],
                }),
                rate_hz: None,
            },
        )
        .unwrap();
        let p = patch(0, a.id.0, Some(9), "/project/name");
        hub.publish_patches(&[p]);
        let ta = texts(&a);
        assert_eq!(ta[0]["params"]["origin"]["seq"], json!(9));
        let tb = texts(&b);
        assert_eq!(tb[0]["method"], "doc.patch");
        assert!(
            tb[0]["params"]["origin"]
                .get("seq")
                .is_none_or(serde_json::Value::is_null)
        );
        assert!(texts(&c).is_empty());
    }

    #[test]
    fn resume_replays_and_keeps_client_id() {
        let hub = hub();
        let a = attach(&hub);
        hub.subscribe(
            &a,
            SubAddParams {
                topic: Topic::DocPatch,
                filter: None,
                rate_hz: None,
            },
        )
        .unwrap();
        let (id, session) = (a.id, a.session);
        hub.detach(id);
        for base in 0..3 {
            let p = patch(base, 99, None, "/project/name");
            hub.publish_patches(&[p]);
        }
        let r = hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            Some((session, DocRev(1))),
        );
        assert_eq!(r.resumed, Some(true));
        assert_eq!(r.client.id, id);
        let revs: Vec<u64> = texts(&r.client)
            .iter()
            .map(|t| t["params"]["rev"].as_u64().unwrap())
            .collect();
        assert_eq!(revs, [2, 3]);
        // Unknown rev: resync required, new id.
        hub.detach(id);
        let r = hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            Some((session, DocRev(77))),
        );
        assert_eq!(r.resumed, Some(false));
        assert_ne!(r.client.id, id);
    }

    #[test]
    fn coalesce_never_merges_across_clients() {
        let ps = [
            patch(0, 2, Some(1), "/a"),
            patch(1, 2, Some(2), "/b"),
            patch(2, 3, None, "/c"),
            patch(3, 2, Some(3), "/d"),
        ];
        let m = coalesce(&ps, &[10; 4]);
        assert_eq!(m.len(), 3);
        assert_eq!((m[0].base_rev, m[0].rev), (DocRev(0), DocRev(2)));
        assert_eq!(m[0].origin.seq, Some(2));
        assert_eq!(m[0].ops.len(), 2);
    }

    #[test]
    fn status_is_always_delivered_and_cached() {
        let hub = hub();
        let a = attach(&hub);
        hub.publish(Outbound::Status(Arc::new(EngineStatus {
            armed: true,
            ..EngineStatus::default()
        })));
        let t = texts(&a);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["method"], "engine.status");
        assert!(hub.status().unwrap().armed);
        assert_eq!(hub.current_health().status, HealthStatus::Ok);
    }

    #[test]
    fn health_lists_power_limiting_as_a_warning() {
        let hub = hub();
        let issue = crate::proto::HealthIssue::PowerLimiting {
            psu: "psu1".into(),
            since_ms: 42,
        };
        hub.publish(Outbound::Status(Arc::new(EngineStatus {
            health_issues: vec![issue.clone()],
            ..EngineStatus::default()
        })));
        let health = hub.current_health();
        assert_eq!(health.status, HealthStatus::Ok, "a warning, not degraded");
        assert_eq!(health.issues, vec![issue]);
        let json = serde_json::to_value(&health).unwrap();
        assert_eq!(
            json["issues"][0],
            serde_json::json!({ "kind": "power_limiting", "psu": "psu1", "since_ms": 42 })
        );
        // Without issues the field is absent.
        hub.publish(Outbound::Status(Arc::new(EngineStatus::default())));
        let json = serde_json::to_value(hub.current_health()).unwrap();
        assert!(json.get("issues").is_none());
    }

    #[test]
    fn health_before_the_first_status_follows_the_boot_mode() {
        assert_eq!(hub().current_health().status, HealthStatus::Ok);
        let safe = Hub::new(
            HubConfig {
                boot_safe_mode: true,
                ..HubConfig::default()
            },
            Arc::new(Metrics::default()),
        );
        assert_eq!(safe.current_health().status, HealthStatus::SafeMode);
        // Once the engine publishes, its own status wins.
        safe.publish(Outbound::Status(Arc::new(EngineStatus::default())));
        assert_eq!(safe.current_health().status, HealthStatus::Ok);
    }

    #[test]
    fn expired_sessions_are_reported_once_and_cannot_resume() {
        let hub = Hub::new(
            HubConfig {
                session_keep: Duration::from_millis(20),
                ..HubConfig::default()
            },
            Arc::new(Metrics::default()),
        );
        let a = attach(&hub);
        let b = attach(&hub);
        let (a_id, a_session) = (a.id, a.session);
        hub.detach(a.id);
        hub.detach(b.id);
        assert!(hub.expire_sessions().is_empty(), "still within the window");
        std::thread::sleep(Duration::from_millis(40));
        let mut gone = hub.expire_sessions();
        gone.sort_unstable();
        assert_eq!(gone, [a_id, b.id]);
        assert!(hub.expire_sessions().is_empty(), "reported once");
        let r = hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            Some((a_session, DocRev(0))),
        );
        assert_eq!(r.resumed, Some(false));
        assert_ne!(r.client.id, a_id);
        // Requeued ids come back on the next call.
        hub.requeue_expired([a_id]);
        assert_eq!(hub.expire_sessions(), [a_id]);
    }

    #[test]
    fn a_failed_resume_reports_the_replaced_session() {
        let hub = hub();
        let a = attach(&hub);
        let (id, session) = (a.id, a.session);
        hub.detach(id);
        // The ring does not reach rev 77: resync required, the old session is gone.
        let r = hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            Some((session, DocRev(77))),
        );
        assert_eq!(r.resumed, Some(false));
        assert_eq!(hub.expire_sessions(), [id]);
    }

    #[test]
    fn display_name_chain_validation_and_resume() {
        let hub = hub();
        let grant = RoleGrant::builtin(Role::Editor, ClientKind::Studio);
        let a = hub
            .attach(
                ClientKind::Studio,
                Arc::new(grant.clone()),
                Arc::new(Outbox::new(OutboxLimits::default())),
                None,
            )
            .client;
        assert_eq!(a.display_name(), format!("client {}", a.id.0));
        a.set_user(Some("lux-studio".to_owned()));
        assert_eq!(a.display_name(), "lux-studio");
        let b = hub
            .attach(
                ClientKind::Studio,
                Arc::new(grant.with_label("FOH editor")),
                Arc::new(Outbox::new(OutboxLimits::default())),
                None,
            )
            .client;
        b.set_user(Some("lux-studio".to_owned()));
        assert_eq!(
            b.display_name(),
            "FOH editor",
            "the token name wins over the app name"
        );
        hub.set_name(&b, "  Operator B  ").unwrap();
        assert_eq!(hub.display_name(b.id), "Operator B");
        for bad in ["", "   ", "tab\there", &"x".repeat(65)] {
            let e = hub.set_name(&b, bad).unwrap_err();
            assert!(
                matches!(&e, LuxError::InvalidParams { path: Some(p), .. } if p == "name"),
                "{bad:?}: {e:?}"
            );
        }
        assert!(
            hub.set_name(&b, &"é".repeat(64)).is_ok(),
            "64 characters (128 bytes)"
        );
        hub.set_name(&b, "Operator B").unwrap();
        // The name survives a resume.
        let (id, session) = (b.id, b.session);
        hub.detach(id);
        let r = hub.attach(
            ClientKind::Studio,
            Arc::new(RoleGrant::builtin(Role::Editor, ClientKind::Studio)),
            Arc::new(Outbox::new(OutboxLimits::default())),
            Some((session, DocRev(0))),
        );
        assert_eq!(r.resumed, Some(true));
        assert_eq!(r.client.display_name(), "Operator B");
        assert_eq!(hub.display_name(ClientId(999)), "client 999");
    }

    #[test]
    fn preemption_notice_carries_the_holders_name() {
        let hub = hub();
        let a = attach(&hub);
        let b = attach(&hub);
        hub.set_name(&b, "Operator B").unwrap();
        hub.publish(Outbound::GesturePreempted {
            client: a.id,
            msg: crate::proto::GesturePreemptedMsg {
                gesture: 7,
                path: "/master/intensity".to_owned(),
                by: b.id.0,
                by_name: String::new(),
            },
        });
        let t = texts(&a);
        assert_eq!(t[0]["method"], "gesture.preempted");
        assert_eq!(t[0]["params"]["gesture"], 7);
        assert_eq!(t[0]["params"]["by_name"], "Operator B");
        assert!(texts(&b).is_empty());
    }

    #[test]
    fn stream_closed_forgets_the_stream_and_notifies_its_owner_once() {
        let hub = hub();
        let a = attach(&hub);
        let b = attach(&hub);
        a.add_stream(OpenStream {
            stream_id: 4,
            spec: StreamSpec {
                kind: crate::stream::StreamKind::Pixels,
                rate_hz: 30.0,
                params: serde_json::json!({"tap": "track"}),
            },
        });
        let msg = crate::proto::StreamClosedMsg {
            stream_id: 4,
            kind: crate::stream::StreamKind::Pixels,
            reason: crate::proto::StreamClosedReason::TargetRemoved,
            message: "Track \"Glow\" was removed".to_owned(),
        };
        hub.publish(Outbound::StreamClosed {
            client: a.id,
            msg: msg.clone(),
        });
        assert!(a.streams().is_empty());
        let t = texts(&a);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["method"], "stream.closed");
        assert_eq!(t[0]["params"]["stream_id"], 4);
        assert_eq!(t[0]["params"]["kind"], "pixels");
        assert_eq!(t[0]["params"]["reason"], "target_removed");
        assert_eq!(t[0]["params"]["message"], "Track \"Glow\" was removed");
        assert!(texts(&b).is_empty());
        // A second notice for a stream the connection no longer has is not delivered.
        hub.publish(Outbound::StreamClosed { client: a.id, msg });
        assert!(texts(&a).is_empty());
    }
}
