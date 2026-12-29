use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Instant;

use sp42_core::{
    ActionExecutionLogEntry, DevAuthCapabilityReport, EntityDiff, EntityDiffReport,
    RenderedHunkPreview, ReviewSession, StructuredDiff, WikitextEditor,
};
use sp42_live::{LiveIngestionSupervisorStatus, RecentChangesBatch};
use sp42_types::{Clock, cache::BoundedCache};
use sp42_wiki::WikiRegistry;
use tokio::sync::{Notify, RwLock};

use crate::coordination::CoordinationRegistry;
use crate::deployment::DeploymentConfig;
use crate::flights::Flights;
use crate::local_env::LocalOAuthConfig;
use crate::wikimedia_capabilities::CapabilityProbeTargets;

/// Keep one ordered deadline per entry. Authorization and counts both see
/// exact expiry without a full-table scan or accumulating stale touch records.
pub(crate) struct ExpiringEntries<T> {
    entries: HashMap<String, T>,
    deadlines: BTreeSet<(i64, String)>,
}

pub(crate) trait Expiring {
    fn deadline(&self) -> i64;
    fn retire(&self) {}
}

impl Expiring for StoredSession {
    fn deadline(&self) -> i64 {
        self.expires_at_ms()
    }

    fn retire(&self) {
        self.capability_cache.retire();
    }
}

impl Expiring for PendingOAuthLogin {
    fn deadline(&self) -> i64 {
        self.expires_at_ms
    }
}

impl<T> Default for ExpiringEntries<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            deadlines: BTreeSet::new(),
        }
    }
}

impl<T: Expiring> ExpiringEntries<T> {
    pub(crate) fn insert(&mut self, id: String, value: T) {
        self.remove(&id);
        self.deadlines.insert((value.deadline(), id.clone()));
        self.entries.insert(id, value);
    }

    pub(crate) fn remove(&mut self, id: &str) -> Option<T> {
        let (key, value) = self.entries.remove_entry(id)?;
        self.deadlines.remove(&(value.deadline(), key));
        value.retire();
        Some(value)
    }

    pub(crate) fn expire(&mut self, now: i64) {
        while self
            .deadlines
            .first()
            .is_some_and(|(deadline, _)| *deadline <= now)
        {
            let (_, id) = self.deadlines.pop_first().expect("deadline was present");
            if let Some(value) = self.entries.remove(&id) {
                value.retire();
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

impl ExpiringEntries<StoredSession> {
    /// Run a synchronous projection or mutation. Failed CSRF checks never
    /// change the deadline. Successful touches replace the old deadline.
    pub(crate) fn inspect<R>(
        &mut self,
        id: Option<&str>,
        now: i64,
        project: impl FnOnce(Option<(&str, &mut StoredSession)>) -> R,
    ) -> R {
        self.expire(now);
        let Some((id, session)) = id.and_then(|id| self.entries.get_mut(id).map(|s| (id, s)))
        else {
            return project(None);
        };
        let old = session.expires_at_ms();
        let result = project(Some((id, session)));
        let new = session.expires_at_ms();
        if old != new {
            let (_, key) = self
                .deadlines
                .take(&(old, id.to_owned()))
                .expect("indexed deadline");
            self.deadlines.insert((new, key));
        }
        result
    }
}

#[cfg(test)]
impl<T> std::ops::Deref for ExpiringEntries<T> {
    type Target = HashMap<String, T>;
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

#[cfg(test)]
impl<T: Expiring> ExpiringEntries<T> {
    pub(crate) fn clear(&mut self) {
        for entry in self.entries.values() {
            entry.retire();
        }
        self.entries.clear();
        self.deadlines.clear();
    }

    pub(crate) fn extend(&mut self, entries: impl IntoIterator<Item = (String, T)>) {
        for (id, value) in entries {
            self.insert(id, value);
        }
    }
}

pub(crate) type SharedSessions = Arc<RwLock<ExpiringEntries<StoredSession>>>;
pub(crate) type SharedCapabilityCache = Arc<SessionCache>;
pub(crate) type SharedPendingOAuthLogins = Arc<RwLock<ExpiringEntries<PendingOAuthLogin>>>;
pub(crate) type SharedIngestionSupervisor =
    Arc<RwLock<HashMap<String, Arc<IngestionSupervisorSnapshot>>>>;
/// A process-local generation, never a session cookie, username or bearer.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct RevisionKey {
    pub(crate) generation: u64,
    grant: u64,
    pub(crate) wiki_id: String,
    rev_id: u64,
    old_rev_id: u64,
    hunk: Option<usize>,
}

pub(crate) struct RevisionAccess {
    grant: Arc<WikiGrant>,
    pub(crate) token: String,
    pub(crate) owner: Option<Arc<SessionCache>>,
}

impl RevisionAccess {
    pub(crate) fn resolve(
        state: &AppState,
        session: Option<&SessionSnapshot>,
        wiki_id: &str,
    ) -> Option<Self> {
        let (owner, token) = match session {
            Some(session) => (&session.capability_cache, session.access_token.as_str()),
            None => (&state.capability_cache, state.shared_local_access_token()?),
        };
        owner
            .revisions
            .get_or_init(|| Arc::downgrade(&state.revisions));
        Some(Self {
            grant: owner.grant(wiki_id, state.clock.now_ms()),
            token: token.to_owned(),
            owner: Some(Arc::clone(owner)),
        })
    }

    pub(crate) fn active(&self) -> bool {
        self.owner.as_ref().is_none_or(|owner| owner.active()) && self.grant.active()
    }

    pub(crate) async fn check(&self, state: &AppState) -> Result<(), String> {
        if self.owner.is_some() {
            state.sessions.write().await.expire(state.clock.now_ms());
        }
        if self.active() {
            Ok(())
        } else {
            Err("revision access expired".into())
        }
    }

    pub(crate) fn key(
        &self,
        wiki_id: &str,
        rev_id: u64,
        old_rev_id: u64,
        hunk: Option<usize>,
    ) -> RevisionKey {
        RevisionKey {
            grant: self.grant.id,
            generation: self.owner.as_ref().map_or(0, |owner| owner.generation),
            wiki_id: wiki_id.into(),
            rev_id,
            old_rev_id,
            hunk,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            grant: Arc::new(WikiGrant {
                id: 0,
                valid: AtomicBool::new(true),
            }),
            token: "fixture".into(),
            owner: None,
        }
    }
}

pub(crate) struct RevisionStore {
    pub(crate) pairs: RevisionBucket<CachedRevisionArtifacts>,
    pub(crate) hunks: RevisionBucket<RenderedHunkPreview>,
}

pub(crate) struct RevisionBucket<T> {
    pub(crate) entries: std::sync::Mutex<BoundedCache<RevisionKey, Arc<T>>>,
    pub(crate) fills: Flights<RevisionKey, Result<Option<Arc<T>>, String>>,
}

impl<T> RevisionBucket<T> {
    fn new(count: usize, bytes: usize) -> Self {
        Self {
            entries: std::sync::Mutex::new(BoundedCache::new(count, bytes, 5 * 60_000)),
            fills: Flights::default(),
        }
    }

    fn purge(&self, generation: u64, wiki: Option<&str>) {
        let matches = |key: &RevisionKey| {
            key.generation == generation && wiki.is_none_or(|wiki| key.wiki_id == wiki)
        };
        self.fills.invalidate_matching(matches, || {
            self.entries
                .lock()
                .expect("revision cache")
                .retain(|key, _| !matches(key));
        });
    }
}

impl Default for RevisionStore {
    fn default() -> Self {
        // One budget for the entire server, independent of session count.
        Self {
            pairs: RevisionBucket::new(96, 48 * 1024 * 1024),
            hunks: RevisionBucket::new(128, 16 * 1024 * 1024),
        }
    }
}

#[derive(Debug)]
pub(crate) struct IngestionSupervisorSnapshot {
    pub(crate) grant: Option<Arc<WikiGrant>>,
    pub(crate) status: LiveIngestionSupervisorStatus,
    /// Events in supervisor rank order. Live views rescore them using their own policy.
    pub(crate) batch: RecentChangesBatch,
}

impl IngestionSupervisorSnapshot {
    pub(crate) fn visible(&self) -> bool {
        self.grant.as_ref().is_none_or(|grant| grant.active())
    }
}

pub(crate) async fn supervisor_snapshot_for_wiki(
    state: &AppState,
    wiki_id: &str,
) -> Option<Arc<IngestionSupervisorSnapshot>> {
    let guard = state.ingestion_supervisor.read().await;
    guard
        .get(wiki_id)
        .filter(|snapshot| snapshot.visible())
        .cloned()
}

/// One stored session plus its poll wake-up channel. `notify_one` stores a
/// permit when no poll is waiting, so feedback queued between an empty drain
/// and the wait registration still wakes the next `notified().await`.
#[derive(Debug)]
pub(crate) struct ReviewSessionEntry {
    pub(crate) session: ReviewSession,
    pub(crate) notify: Arc<Notify>,
}

pub(crate) type SharedReviewSessions = Arc<RwLock<HashMap<String, ReviewSessionEntry>>>;

#[derive(Debug, Clone)]
pub(crate) struct RevisionArtifacts {
    pub(crate) diff: Arc<StructuredDiff>,
    pub(crate) media_diff: Option<Arc<sp42_core::MediaDiffReport>>,
}

pub(crate) struct CachedRevisionArtifacts {
    pub(crate) artifacts: RevisionArtifacts,
    pub(crate) entity: Option<CachedEntity>,
}

pub(crate) struct CachedEntity {
    pub(crate) value: std::sync::Mutex<EntityValue>,
    pub(crate) fills: Flights<(), Result<Arc<EntityDiffReport>, String>>,
    pub(crate) budget: usize,
}

pub(crate) enum EntityValue {
    Pending(Arc<EntityDiff>),
    Ready(Arc<EntityDiffReport>),
}

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) operations: Arc<crate::operation_locks::OperationLocks>,
    pub(crate) verification: Option<Arc<crate::config::Verification>>,
    pub(crate) capability_cache: SharedCapabilityCache,
    pub(crate) sessions: SharedSessions,
    pub(crate) pending_oauth_logins: SharedPendingOAuthLogins,
    pub(crate) revisions: Arc<RevisionStore>,
    pub(crate) http_client: reqwest::Client,
    pub(crate) local_oauth: LocalOAuthConfig,
    pub(crate) runtime_storage_root: PathBuf,
    pub(crate) ingestion_supervisor: SharedIngestionSupervisor,
    pub(crate) capability_targets: CapabilityProbeTargets,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) coordination: CoordinationRegistry,
    pub(crate) shutdown: crate::shutdown::Shutdown,
    pub(crate) review_sessions: SharedReviewSessions,
    pub(crate) deployment: DeploymentConfig,
    pub(crate) wiki_registry: WikiRegistry,
    pub(crate) wikitext_editor: Arc<dyn WikitextEditor>,
    pub(crate) next_client_id: Arc<AtomicU64>,
    pub(crate) started_at: Instant,
}

impl AppState {
    pub(crate) fn default_wiki_id(&self) -> &str {
        self.wiki_registry.default_wiki_id()
    }

    /// The shared local dev access token, usable as a session identity ONLY in
    /// local deployment mode. This is the single gate for the env token: outside
    /// local mode per-user OAuth is the required identity, so every consumer —
    /// request fallback, capability probe, and the availability/bootstrap flags
    /// reported to clients — goes through here rather than reading the raw token
    /// directly. Returns `None` (token absent or non-local mode) accordingly.
    /// Codex review #90.
    pub(crate) fn shared_local_access_token(&self) -> Option<&str> {
        self.deployment
            .mode
            .permits_dev_token_bootstrap()
            .then(|| self.local_oauth.access_token())
            .flatten()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CachedCapabilityReport {
    pub(crate) fetched_at_ms: i64,
    pub(crate) report: DevAuthCapabilityReport,
}

/// One sign-in and wiki. The numeric identifier isolates new fills
/// from retired work without putting a bearer in a key.
#[derive(Debug)]
pub(crate) struct WikiGrant {
    pub(crate) id: u64,
    valid: AtomicBool,
}

impl WikiGrant {
    pub(crate) fn active(&self) -> bool {
        self.valid.load(Ordering::Acquire)
    }
}

/// Only the registry owns this wrapper. Expiration, capacity eviction and
/// explicit revocation all fence outstanding readers before reusing a wiki.
struct RegisteredGrant(Arc<WikiGrant>);

impl Drop for RegisteredGrant {
    fn drop(&mut self) {
        self.0.valid.store(false, Ordering::Release);
    }
}

enum Reports {
    Session(BoundedCache<String, CachedCapabilityReport>),
    // Keep the latest observation even after its TTL for the health endpoint.
    Local(Option<Arc<CachedCapabilityReport>>),
}

impl Reports {
    fn evict(&mut self, wiki_id: &str) {
        match self {
            Self::Session(reports) => {
                reports.remove(&wiki_id.to_owned());
            }
            Self::Local(last) => {
                if last
                    .as_ref()
                    .is_some_and(|cache| cache.report.wiki_id == wiki_id)
                {
                    *last = None;
                }
            }
        }
    }
}

/// A fresh owner for each sign-in. Snapshots can outlive a logout, but
/// cannot repopulate the retired owner's reports.
pub(crate) struct SessionCache {
    grants: std::sync::Mutex<BoundedCache<String, RegisteredGrant>>,
    revisions: OnceLock<Weak<RevisionStore>>,
    generation: u64,
    pub(crate) probes: Flights<(String, u64), DevAuthCapabilityReport>,
    active: AtomicBool,
    reports: std::sync::Mutex<Reports>,
}

impl Default for SessionCache {
    fn default() -> Self {
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        Self {
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
            grants: std::sync::Mutex::new(BoundedCache::new(128, 64 * 1024, 5 * 60_000)),
            revisions: OnceLock::new(),
            active: AtomicBool::new(true),
            probes: Flights::default(),
            reports: std::sync::Mutex::new(Reports::Session(BoundedCache::new(
                16,
                512 * 1024,
                crate::CAPABILITY_CACHE_TTL_MS,
            ))),
        }
    }
}

impl SessionCache {
    pub(crate) fn local() -> Self {
        Self {
            reports: std::sync::Mutex::new(Reports::Local(None)),
            ..Self::default()
        }
    }

    pub(crate) fn local_report(&self) -> Option<Arc<CachedCapabilityReport>> {
        match &*self.reports.lock().expect("reports") {
            Reports::Local(cache) => cache.clone(),
            Reports::Session(_) => None,
        }
    }

    pub(crate) fn grant(&self, wiki_id: &str, now: i64) -> Arc<WikiGrant> {
        static NEXT_GRANT: AtomicU64 = AtomicU64::new(1);
        let mut grants = self.grants.lock().expect("grants");
        let key = wiki_id.to_owned();
        if let Some(scope) = grants.get(&key, now) {
            return Arc::clone(&scope.0);
        }
        let grant = Arc::new(WikiGrant {
            id: NEXT_GRANT.fetch_add(1, Ordering::Relaxed),
            valid: AtomicBool::new(self.active()),
        });
        let bytes = key.len().saturating_add(std::mem::size_of::<WikiGrant>());
        grants.insert(key, RegisteredGrant(Arc::clone(&grant)), bytes, now);
        grant
    }

    pub(crate) fn seeded(report: DevAuthCapabilityReport, fetched_at_ms: i64) -> Arc<Self> {
        let owner = Arc::new(Self::default());
        owner.insert(
            report.wiki_id.clone(),
            CachedCapabilityReport {
                fetched_at_ms,
                report,
            },
        );
        owner
    }

    fn retire(&self) {
        self.active.store(false, Ordering::Release);
        self.grants.lock().expect("grants").clear();
        self.probes.clear();
        self.purge_revisions(None);
        match &mut *self.reports.lock().expect("reports") {
            Reports::Session(reports) => reports.clear(),
            Reports::Local(last) => *last = None,
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn purge_revisions(&self, wiki: Option<&str>) {
        if let Some(store) = self.revisions.get().and_then(Weak::upgrade) {
            store.pairs.purge(self.generation, wiki);
            store.hunks.purge(self.generation, wiki);
        }
    }

    pub(crate) fn invalidate(&self, wiki_id: &str) {
        // Admission uses the same mutex. A new request cannot observe a
        // replacement grant before the previous owner's values are gone.
        let mut grants = self.grants.lock().expect("grants");
        drop(grants.remove(&wiki_id.to_owned()));
        self.probes
            .invalidate_matching(|(wiki, _)| wiki == wiki_id, || self.evict(wiki_id));
        self.purge_revisions(Some(wiki_id));
    }

    pub(crate) fn evict(&self, wiki_id: &str) {
        self.reports.lock().expect("reports").evict(wiki_id);
    }

    pub(crate) fn get(&self, wiki_id: &str, now: i64) -> Option<DevAuthCapabilityReport> {
        let mut reports = self.reports.lock().expect("reports");
        if !self.active() {
            return None;
        }
        let cache = match &mut *reports {
            Reports::Session(cache) => cache.get(&wiki_id.to_owned(), now),
            Reports::Local(last) => last.as_deref().filter(|cache| {
                cache.report.wiki_id == wiki_id && crate::cache_is_fresh(cache, now)
            }),
        }?;
        Some(cache.report.clone())
    }

    pub(crate) fn insert(&self, wiki_id: String, entry: CachedCapabilityReport) {
        let report = &entry.report;
        let weight = if report.checked && report.error.is_none() && report.wiki_id == wiki_id {
            serde_json::to_vec(report)
                .ok()
                .map(|bytes| bytes.len().saturating_add(wiki_id.len()))
        } else {
            None
        };
        let mut reports = self.reports.lock().expect("reports");
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        if let Some(weight) = weight {
            let time = entry.fetched_at_ms;
            match &mut *reports {
                Reports::Session(cache) => {
                    cache.insert(wiki_id, entry, weight, time);
                }
                Reports::Local(last) => *last = Some(Arc::new(entry)),
            }
        } else {
            reports.evict(&wiki_id);
        }
    }
}

#[derive(Clone)]
pub(crate) struct StoredSession {
    pub(crate) username: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) access_token: String,
    pub(crate) refresh_token: Option<String>,
    pub(crate) upstream_access_expires_at_ms: Option<i64>,
    pub(crate) bridge_mode: String,
    pub(crate) csrf_token: String,
    pub(crate) created_at_ms: i64,
    pub(crate) last_seen_at_ms: i64,
    pub(crate) capability_cache: Arc<SessionCache>,
    pub(crate) action_history: Vec<ActionExecutionLogEntry>,
}

impl StoredSession {
    pub(crate) const ABSOLUTE_TIMEOUT_MS: i64 = 8 * 60 * 60 * 1000;
    const IDLE_TIMEOUT_MS: i64 = 30 * 60 * 1000;

    // Derive the deadline on creation, observation and touch. Even a fresh
    // session cannot outlive the upstream bearer (no refresh, ADR-0014).
    pub(crate) fn expires_at_ms(&self) -> i64 {
        let idle = self.last_seen_at_ms.saturating_add(Self::IDLE_TIMEOUT_MS);
        let absolute = self.created_at_ms.saturating_add(Self::ABSOLUTE_TIMEOUT_MS);
        let local = idle.min(absolute);
        self.upstream_access_expires_at_ms
            .map_or(local, |token| local.min(token))
    }

    pub(crate) fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at_ms()
    }
}

#[derive(Clone)]
pub(crate) struct PendingOAuthLogin {
    pub(crate) wiki_id: String,
    pub(crate) state: String,
    pub(crate) verifier: String,
    pub(crate) redirect_uri: String,
    pub(crate) redirect_after_login: String,
    pub(crate) expires_at_ms: i64,
}

#[derive(Clone)]
pub(crate) struct SessionSnapshot {
    pub(crate) capability_cache: Arc<SessionCache>,
    pub(crate) session_id: String,
    pub(crate) username: String,
    pub(crate) scopes: Vec<String>,
    pub(crate) expires_at_ms: i64,
    pub(crate) upstream_access_expires_at_ms: Option<i64>,
    pub(crate) refresh_available: bool,
    pub(crate) access_token: String,
    pub(crate) bridge_mode: String,
    pub(crate) csrf_token: String,
}

impl fmt::Debug for StoredSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredSession")
            .field("expires_at_ms", &self.expires_at_ms())
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for PendingOAuthLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingOAuthLogin")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for SessionSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSnapshot")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{PendingOAuthLogin, SessionCache, SessionSnapshot, StoredSession};

    #[test]
    fn grant_reuse_is_bounded_and_eviction_retires_waiters() {
        let owner = SessionCache::default();
        let initial = owner.grant("wiki0", 10);
        assert_eq!(owner.grant("wiki0", 11).id, initial.id);
        for i in 1..=128 {
            assert!(owner.grant(&format!("wiki{i}"), 11).active());
        }
        assert!(!initial.active());
        let next = owner.grant("wiki0", 12);
        assert_ne!(next.id, initial.id);
        assert_ne!(owner.grant("wiki0", 12 + 5 * 60_000).id, next.id);
        assert!(!next.active());
        let current = owner.grant("wiki0", 5 * 60_013);
        let other = owner.grant("wiki1", 5 * 60_013);
        owner.invalidate("wiki0");
        assert!(!current.active());
        assert!(other.active());
        owner.retire();
        assert!(!other.active());
        assert!(!owner.grant("wiki1", 5 * 60_014).active());
    }

    #[test]
    fn bounded_reports_reject_failed_seeds_and_clock_rollback() {
        let report = |wiki: &str| sp42_core::DevAuthCapabilityReport {
            checked: true,
            wiki_id: wiki.into(),
            ..Default::default()
        };
        let mut failure = report("test");
        failure.error = Some("failed lookup".into());
        assert!(SessionCache::seeded(failure, 50).get("test", 51).is_none());
        let cache = SessionCache::seeded(report("test"), 50);
        assert!(cache.get("test", 49).is_none());
        for i in 0..20 {
            let key = format!("wiki{i}");
            cache.insert(
                key.clone(),
                super::CachedCapabilityReport {
                    fetched_at_ms: 50,
                    report: report(&key),
                },
            );
        }
        assert!(
            matches!(&*cache.reports.lock().unwrap(), super::Reports::Session(reports) if reports.len() == 16)
        );
        assert!(cache.get("wiki0", 51).is_none());
        assert!(cache.get("wiki19", 51).is_some());
        assert!(
            cache
                .get("wiki19", 50 + crate::CAPABILITY_CACHE_TTL_MS)
                .is_none()
        );
        let mut huge = report("oversize");
        huge.notes.push("x".repeat(512 * 1024));
        cache.insert(
            "oversize".into(),
            super::CachedCapabilityReport {
                fetched_at_ms: 50,
                report: huge,
            },
        );
        assert!(cache.get("oversize", 51).is_none());
    }

    #[test]
    fn session_debug_excludes_identity_credentials_and_redirects() {
        let marker = "private-session-canary";
        let stored = StoredSession {
            username: marker.into(),
            scopes: vec![marker.into()],
            access_token: marker.into(),
            refresh_token: Some(marker.into()),
            upstream_access_expires_at_ms: None,
            bridge_mode: marker.into(),
            csrf_token: marker.into(),
            created_at_ms: 0,
            last_seen_at_ms: 0,
            capability_cache: std::sync::Arc::default(),
            action_history: vec![],
        };
        let pending = PendingOAuthLogin {
            wiki_id: marker.into(),
            state: marker.into(),
            verifier: marker.into(),
            redirect_uri: marker.into(),
            redirect_after_login: marker.into(),
            expires_at_ms: 42,
        };
        let snapshot = SessionSnapshot {
            capability_cache: stored.capability_cache.clone(),
            session_id: marker.into(),
            username: marker.into(),
            scopes: vec![marker.into()],
            expires_at_ms: 42,
            upstream_access_expires_at_ms: None,
            refresh_available: true,
            access_token: marker.into(),
            bridge_mode: marker.into(),
            csrf_token: marker.into(),
        };
        for log in [
            format!("{stored:?}"),
            format!("{pending:#?}"),
            format!("{snapshot:?}"),
        ] {
            assert!(log.contains("expires_at_ms"));
            assert!(!log.contains(marker));
        }
    }
}
