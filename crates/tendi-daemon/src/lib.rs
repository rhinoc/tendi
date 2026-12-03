use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
use std::sync::OnceLock;

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use serde_json::{Value, json};

mod cancellable_job;
mod operation_coordinator;
mod preview_store;
mod request_scheduler;
mod rpc_admission;
mod session_ownership;
use operation_coordinator::OperationCoordinator;
use preview_store::PreviewStore;
use tendi_core::generated::runtime_contract as runtime_schema;

include!("generated/runtime_dispatch.rs");

pub const SESSION_OWNERSHIP_EVENT: &str = runtime_schema::EventName::SessionsOwnership.as_str();
pub const SESSION_SCAN_EVENT: &str = runtime_schema::EventName::SessionsScan.as_str();
pub const ANALYTICS_PROGRESS_EVENT: &str = runtime_schema::EventName::AnalyticsProgress.as_str();
pub const ANALYTICS_REVISION_EVENT: &str = runtime_schema::EventName::AnalyticsRevision.as_str();
pub const SKILL_UPDATE_EVENT: &str = runtime_schema::EventName::SkillsUpdates.as_str();
pub const SKILL_CHANGED_EVENT: &str = runtime_schema::EventName::SkillsChanged.as_str();
pub const PROJECTION_CHANGED_EVENT: &str = runtime_schema::EventName::ProjectionChanged.as_str();
pub const CONFIG_CHANGED_EVENT: &str = runtime_schema::EventName::ConfigChanged.as_str();
const SESSION_SCAN_BATCH_SIZE: usize = 32;
const ANALYTICS_PARTIAL_REVISION_INTERVAL: Duration = Duration::from_secs(5);
const SESSION_WATCH_DEBOUNCE: Duration = Duration::from_millis(500);
const CONFIG_WATCH_DEBOUNCE: Duration = Duration::from_millis(150);
const SKILL_WATCH_DEBOUNCE: Duration = Duration::from_millis(150);
const SESSION_WATCH_RETRY_INITIAL: Duration = Duration::from_millis(500);
const SESSION_WATCH_RETRY_MAX: Duration = Duration::from_secs(30);
const DATABASE_RECOVERY_RETRY_INITIAL: Duration = Duration::from_secs(1);
const DATABASE_RECOVERY_RETRY_MAX: Duration = Duration::from_secs(30);
const DATABASE_RECOVERY_WAIT: Duration = Duration::from_secs(2);
const DATABASE_RECOVERY_SUCCESS_COOLDOWN: Duration = Duration::from_secs(2);
const DATABASE_RECOVERY_FAILURE_COOLDOWN: Duration = Duration::from_secs(1);
const SKILL_RECONCILIATION_RETRY_INITIAL: Duration = Duration::from_secs(2);
const SKILL_RECONCILIATION_RETRY_MAX: Duration = Duration::from_secs(30);
const SESSION_SEARCH_MAINTENANCE_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[cfg(test)]
fn ensure_test_environment() {
    static TEST_HOME: OnceLock<PathBuf> = OnceLock::new();

    TEST_HOME.get_or_init(|| {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time before epoch")
            .as_nanos();
        let raw_home = std::env::temp_dir().join(format!(
            "tendi-daemon-test-home-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir_all(&raw_home).expect("create isolated daemon test home");
        let home = fs::canonicalize(&raw_home).expect("canonicalize isolated daemon test home");
        let state = home.join(".state");
        let config = home.join(".config");
        let cache = home.join(".cache");
        let log_dir = home.join("logs");

        for directory in [&state, &config, &cache, &log_dir] {
            fs::create_dir_all(directory).expect("create isolated daemon test directory");
        }

        unsafe {
            std::env::set_var("HOME", &home);
            std::env::set_var("XDG_STATE_HOME", &state);
            std::env::set_var("XDG_CONFIG_HOME", &config);
            std::env::set_var("XDG_CACHE_HOME", &cache);
            std::env::remove_var("CODEX_HOME");
            std::env::remove_var("AUTOHAND_HOME");
            std::env::remove_var("GROK_HOME");
            std::env::remove_var("HERMES_HOME");
            std::env::remove_var("VIBE_HOME");
            std::env::set_var("TENDI_LOG_DIR", &log_dir);
            std::env::remove_var("TENDI_LOG_PATH");
        }

        home
    });
}

#[derive(Debug, Clone, Serialize)]
pub struct DaemonError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl DaemonError {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    fn with_data(code: impl Into<String>, message: impl Into<String>, data: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: Some(data),
        }
    }
}

pub type DaemonEvent = runtime_schema::RuntimeEventEnvelope;

#[derive(Debug, Clone)]
struct EventHub {
    next_id: Arc<AtomicU64>,
    state: Arc<Mutex<EventHubState>>,
}

#[derive(Debug, Default)]
struct EventHubState {
    history: VecDeque<DaemonEvent>,
    subscribers: Vec<Sender<DaemonEvent>>,
}

#[derive(Debug)]
pub struct DaemonEventSubscription {
    receiver: Receiver<DaemonEvent>,
}

impl DaemonEventSubscription {
    pub fn recv_timeout(&self, timeout: Duration) -> Result<DaemonEvent, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }
}

fn runtime_event(event: &str, payload: Value) -> runtime_schema::RuntimeEventPayload {
    match event {
        SESSION_SCAN_EVENT => {
            let mut event: runtime_schema::SessionScanEvent = serde_json::from_value(payload)
                .expect("session scan event matches generated schema");
            event
                .upserts
                .iter_mut()
                .for_each(enrich_session_resume_capabilities);
            runtime_schema::RuntimeEventPayload::SessionsScan(event)
        }
        ANALYTICS_PROGRESS_EVENT => runtime_schema::RuntimeEventPayload::AnalyticsProgress(
            serde_json::from_value(payload)
                .expect("analytics progress event matches generated schema"),
        ),
        ANALYTICS_REVISION_EVENT => runtime_schema::RuntimeEventPayload::AnalyticsRevision(
            serde_json::from_value(payload)
                .expect("analytics revision event matches generated schema"),
        ),
        SKILL_UPDATE_EVENT => runtime_schema::RuntimeEventPayload::SkillsUpdates(
            serde_json::from_value(payload).expect("skills update event matches generated schema"),
        ),
        SKILL_CHANGED_EVENT => runtime_schema::RuntimeEventPayload::SkillsChanged(
            serde_json::from_value(payload).expect("skills changed event matches generated schema"),
        ),
        PROJECTION_CHANGED_EVENT => runtime_schema::RuntimeEventPayload::ProjectionChanged(
            serde_json::from_value(payload)
                .expect("projection changed event matches generated schema"),
        ),
        CONFIG_CHANGED_EVENT => runtime_schema::RuntimeEventPayload::ConfigChanged(
            serde_json::from_value(payload).expect("config changed event matches generated schema"),
        ),
        _ => panic!("unsupported runtime event: {event}"),
    }
}

impl EventHub {
    fn subscribe(&self) -> DaemonEventSubscription {
        self.subscribe_from(None)
    }

    fn subscribe_from(&self, last_event_id: Option<u64>) -> DaemonEventSubscription {
        let (sender, receiver) = mpsc::channel();
        if let Ok(mut state) = self.state.lock() {
            if let Some(last_event_id) = last_event_id {
                for event in state
                    .history
                    .iter()
                    .filter(|event| event.id > last_event_id)
                {
                    let _ = sender.send(event.clone());
                }
            }
            state.subscribers.push(sender);
        }
        DaemonEventSubscription { receiver }
    }

    fn publish_revisioned(
        &self,
        event: &str,
        payload: Value,
        scope_key: &tendi_core::ScopeKey,
        domain: &str,
        operation_id: &tendi_core::OperationId,
        base_revision: tendi_core::Revision,
        revision: tendi_core::Revision,
        source_version: Option<&tendi_core::SourceVersion>,
    ) {
        self.publish_with_metadata(
            event,
            payload,
            Some(scope_key.as_str().to_string()),
            Some(domain.to_string()),
            Some(operation_id.as_str().to_string()),
            Some(base_revision.value()),
            Some(revision.value()),
            source_version.map(|value| value.as_str().to_string()),
        );
    }

    fn publish_with_metadata(
        &self,
        event: &str,
        payload: Value,
        scope_key: Option<String>,
        domain: Option<String>,
        operation_id: Option<String>,
        base_revision: Option<u64>,
        revision: Option<u64>,
        source_version: Option<String>,
    ) {
        let Some(payload) = payload.as_object().cloned() else {
            tendi_core::logging::global().error(
                "runtime event payload must be an object",
                json!({ "event": event }),
            );
            return;
        };
        let event = DaemonEvent {
            id: self.next_id.fetch_add(1, Ordering::Relaxed) + 1,
            event: event.to_string(),
            payload,
            scope_key,
            domain,
            operation_id,
            base_revision,
            revision,
            source_version,
        };
        let contract_event = runtime_schema::RuntimeEventEnvelope {
            id: event.id,
            event: event.event.clone(),
            payload: event.payload.clone(),
            scope_key: event.scope_key.clone(),
            domain: event.domain.clone(),
            operation_id: event.operation_id.clone(),
            base_revision: event.base_revision,
            revision: event.revision,
            source_version: event.source_version.clone(),
        };
        if let Err(error) = runtime_schema::validate_event(&contract_event) {
            tendi_core::logging::global()
                .error("runtime event contract failed", json!({ "error": error }));
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.history.push_back(event.clone());
        while state.history.len() > 256 {
            state.history.pop_front();
        }
        state
            .subscribers
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }
}

#[derive(Debug, Clone)]
struct AnalyticsRefreshJob {
    phase: &'static str,
    scope_key: tendi_core::ScopeKey,
    sessions: Vec<tendi_core::SessionRecord>,
}

#[derive(Default, Debug)]
struct SessionWatcherState {
    watcher: Option<RecommendedWatcher>,
    watched_paths: BTreeSet<PathBuf>,
    dynamic_roots: Vec<PathBuf>,
    watch_plan: Option<tendi_core::sessions::SessionWatchPlan>,
}

#[derive(Debug)]
struct SessionWatchRetryState {
    paths: BTreeSet<PathBuf>,
    retry_at: Option<Instant>,
    delay: Duration,
}

impl Default for SessionWatchRetryState {
    fn default() -> Self {
        Self {
            paths: BTreeSet::new(),
            retry_at: None,
            delay: SESSION_WATCH_RETRY_INITIAL,
        }
    }
}

#[derive(Debug)]
struct SessionRuntime {
    generation: AtomicU64,
    scan_running: AtomicBool,
    watch_revision: AtomicU64,
    completed_revision: AtomicU64,
    watcher: Mutex<SessionWatcherState>,
    retry: Mutex<SessionWatchRetryState>,
    watch_tx: Sender<notify::Result<Event>>,
    analytics_tx: Sender<AnalyticsRefreshJob>,
}

#[derive(Default, Debug)]
struct ConfigWatcherState {
    watcher: Option<RecommendedWatcher>,
    watched_paths: BTreeSet<PathBuf>,
    watched_dirs: BTreeSet<PathBuf>,
}

#[derive(Debug)]
struct ConfigRuntime {
    watcher: Mutex<ConfigWatcherState>,
    watch_tx: Sender<notify::Result<Event>>,
}

#[derive(Default, Debug)]
struct SkillWatcherState {
    watcher: Option<RecommendedWatcher>,
    watched_paths: BTreeSet<PathBuf>,
}

#[derive(Debug)]
struct SkillRuntime {
    watcher: Mutex<SkillWatcherState>,
    watch_tx: Sender<notify::Result<Event>>,
}

#[derive(Default, Debug)]
struct RuleWatcherState {
    watcher: Option<RecommendedWatcher>,
    watched_files: BTreeSet<PathBuf>,
    watched_dirs: BTreeSet<PathBuf>,
}

#[derive(Debug)]
struct RuleRuntime {
    watcher: Mutex<RuleWatcherState>,
    watch_tx: Sender<notify::Result<Event>>,
}

#[derive(Debug)]
struct SkillAddPreview {
    options: tendi_core::skills::SkillAddOptions,
    plan: tendi_core::skills::SkillAddPlan,
    source_fingerprint: String,
}

#[derive(Debug)]
struct SkillUpdatePreview {
    skill_ids: Vec<String>,
    plan: tendi_core::skills::SkillUpdatePlan,
}

#[derive(Debug, Clone)]
struct SkillUpdateCheckCache {
    projection_revision: tendi_core::Revision,
    reports: Vec<tendi_core::skills::SkillUpdateReport>,
    skill_fingerprints: BTreeMap<String, String>,
    checked_at: Instant,
}

const SKILL_UPDATE_REPORT_CACHE_TTL: Duration = Duration::from_secs(15);

#[derive(Clone, Copy)]
enum SkillUpdateCacheUse {
    Check,
    Preview,
}

#[derive(Debug)]
struct SkillDistributionPreview {
    sources: Vec<PathBuf>,
    target: tendi_core::SkillTarget,
    scope: tendi_core::SkillInstallScope,
    plans: Vec<tendi_core::skills::SkillDistributionPlan>,
}

#[derive(Debug)]
struct StorageRecoveryState {
    degraded: bool,
    in_progress: bool,
    last_completed_at: Option<Instant>,
    last_succeeded: bool,
    last_error: Option<String>,
}

impl Default for StorageRecoveryState {
    fn default() -> Self {
        Self {
            degraded: false,
            in_progress: false,
            last_completed_at: None,
            last_succeeded: false,
            last_error: None,
        }
    }
}

#[derive(Debug, Default)]
struct StorageRecoveryRuntime {
    state: Mutex<StorageRecoveryState>,
    changed: Condvar,
}

#[derive(Debug)]
struct SkillReconciliationBackoff {
    retry_at: Instant,
    delay: Duration,
    failure_count: u32,
    blocked_until_event: bool,
}

#[derive(Debug)]
struct DaemonState {
    background_enabled: bool,
    cwd: PathBuf,
    database_path: PathBuf,
    storage_recovery: StorageRecoveryRuntime,
    events: EventHub,
    requests: request_scheduler::RequestScheduler,
    session_operations: OperationCoordinator,
    analytics_operations: OperationCoordinator,
    projection_refreshes: Mutex<BTreeSet<String>>,
    skill_reconciliation_backoff: Mutex<BTreeMap<PathBuf, SkillReconciliationBackoff>>,
    session_runtime: Arc<SessionRuntime>,
    session_ownership: session_ownership::OwnershipRuntime,
    config_runtime: Arc<ConfigRuntime>,
    skill_runtime: Arc<SkillRuntime>,
    rule_runtime: Arc<RuleRuntime>,
    session_skill_index_running: AtomicBool,
    skill_update: cancellable_job::CancellableJob,
    backup_sync_running: AtomicBool,
    add_preview: Mutex<PreviewStore<SkillAddPreview>>,
    update_preview: Mutex<PreviewStore<SkillUpdatePreview>>,
    skill_update_check: Mutex<Option<SkillUpdateCheckCache>>,
    distribution_preview: Mutex<PreviewStore<SkillDistributionPreview>>,
    preview_sequence: Mutex<u64>,
}

#[derive(Debug)]
struct DaemonLifecycle {
    shutdown: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl DaemonLifecycle {
    fn new() -> Self {
        Self {
            shutdown: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
        }
    }

    fn is_shutting_down(&self) -> bool {
        self.shutdown.load(Ordering::Acquire)
    }

    fn shutdown_and_join(&self) {
        if self.shutdown.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Ok(mut workers) = self.workers.lock() {
            for worker in workers.drain(..) {
                let _ = worker.join();
            }
        }
    }
}

#[derive(Debug)]
pub struct Daemon {
    state: Arc<DaemonState>,
    lifecycle: Arc<DaemonLifecycle>,
    owner: bool,
    #[cfg(test)]
    test_database_path: Option<PathBuf>,
}

impl Clone for Daemon {
    fn clone(&self) -> Self {
        Self {
            state: Arc::clone(&self.state),
            lifecycle: Arc::clone(&self.lifecycle),
            owner: false,
            #[cfg(test)]
            test_database_path: None,
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if self.owner {
            self.shutdown();
            #[cfg(test)]
            if let Some(path) = self.test_database_path.take() {
                cleanup_test_database(&path);
            }
        }
    }
}

impl Daemon {
    pub fn new(cwd: PathBuf) -> Self {
        Self::with_database(
            cwd,
            tendi_core::storage::default_db_path().expect("default database path"),
            true,
        )
    }

    /// Embedders own whether watchers and recovery start; storage identity is
    /// injected independently and is used by every request and background job.
    pub fn with_database(cwd: PathBuf, database_path: PathBuf, start_background: bool) -> Self {
        #[cfg(test)]
        ensure_test_environment();

        let (watch_tx, watch_rx) = mpsc::channel();
        let (config_watch_tx, config_watch_rx) = mpsc::channel();
        let (skill_watch_tx, skill_watch_rx) = mpsc::channel();
        let (rule_watch_tx, rule_watch_rx) = mpsc::channel();
        let (analytics_tx, analytics_rx) = mpsc::channel();
        let events = EventHub {
            next_id: Arc::new(AtomicU64::new(0)),
            state: Arc::new(Mutex::new(EventHubState::default())),
        };
        let session_runtime = Arc::new(SessionRuntime {
            generation: AtomicU64::new(0),
            scan_running: AtomicBool::new(false),
            watch_revision: AtomicU64::new(0),
            completed_revision: AtomicU64::new(0),
            watcher: Mutex::new(SessionWatcherState::default()),
            retry: Mutex::new(SessionWatchRetryState::default()),
            watch_tx,
            analytics_tx,
        });
        let config_runtime = Arc::new(ConfigRuntime {
            watcher: Mutex::new(ConfigWatcherState::default()),
            watch_tx: config_watch_tx,
        });
        let skill_runtime = Arc::new(SkillRuntime {
            watcher: Mutex::new(SkillWatcherState::default()),
            watch_tx: skill_watch_tx,
        });
        let rule_runtime = Arc::new(RuleRuntime {
            watcher: Mutex::new(RuleWatcherState::default()),
            watch_tx: rule_watch_tx,
        });
        let lifecycle = Arc::new(DaemonLifecycle::new());
        let daemon = Self {
            state: Arc::new(DaemonState {
                background_enabled: start_background,
                cwd,
                database_path,
                storage_recovery: StorageRecoveryRuntime::default(),
                events,
                requests: request_scheduler::RequestScheduler::default(),
                session_operations: OperationCoordinator::named("session-metadata"),
                analytics_operations: OperationCoordinator::named("analytics"),
                projection_refreshes: Mutex::new(BTreeSet::new()),
                skill_reconciliation_backoff: Mutex::new(BTreeMap::new()),
                session_runtime,
                session_ownership: session_ownership::OwnershipRuntime::new(),
                config_runtime,
                skill_runtime,
                rule_runtime,
                session_skill_index_running: AtomicBool::new(false),
                skill_update: cancellable_job::CancellableJob::default(),
                backup_sync_running: AtomicBool::new(false),
                add_preview: Mutex::new(PreviewStore::default()),
                update_preview: Mutex::new(PreviewStore::default()),
                skill_update_check: Mutex::new(None),
                distribution_preview: Mutex::new(PreviewStore::default()),
                preview_sequence: Mutex::new(0),
            }),
            lifecycle: Arc::clone(&lifecycle),
            owner: true,
            #[cfg(test)]
            test_database_path: None,
        };
        if !start_background {
            return daemon;
        }
        if let Ok(recovered) = daemon
            .open_store()
            .and_then(|store| store.recover_inflight_operations())
        {
            if recovered > 0 {
                tendi_core::logging::global().warn(
                    "recovered unfinished operations",
                    json!({ "count": recovered }),
                );
            }
        }
        let ownership_daemon = daemon.clone();
        let ownership_worker = thread::Builder::new()
            .name("tendi-session-ownership".into())
            .spawn(move || session_ownership::run(ownership_daemon))
            .expect("session ownership worker must start");
        let watch_daemon = daemon.clone();
        let watch_worker = thread::spawn(move || session_watch_loop(watch_daemon, watch_rx));
        let analytics_daemon = daemon.clone();
        let analytics_worker =
            thread::spawn(move || session_analytics_loop(analytics_daemon, analytics_rx));
        let search_daemon = daemon.clone();
        let search_worker = thread::Builder::new()
            .name("tendi-session-search".to_string())
            .spawn(move || session_search_loop(search_daemon))
            .expect("session search worker must start");
        let config_daemon = daemon.clone();
        let config_worker =
            thread::spawn(move || config_watch_loop(config_daemon, config_watch_rx));
        let skill_daemon = daemon.clone();
        let skill_worker = thread::spawn(move || skill_watch_loop(skill_daemon, skill_watch_rx));
        let rule_daemon = daemon.clone();
        let rule_worker = thread::spawn(move || rule_watch_loop(rule_daemon, rule_watch_rx));
        let projection_daemon = daemon.clone();
        let projection_worker = thread::spawn(move || projection_recovery_loop(projection_daemon));
        lifecycle
            .workers
            .lock()
            .expect("daemon worker registry is healthy")
            .extend([
                ownership_worker,
                watch_worker,
                analytics_worker,
                search_worker,
                config_worker,
                skill_worker,
                rule_worker,
                projection_worker,
            ]);
        daemon.initialize_config_watcher();
        daemon
    }

    pub fn shutdown(&self) {
        self.state.skill_update.cancel();
        self.lifecycle.shutdown_and_join();
        self.state.requests.shutdown();
        self.state.session_operations.shutdown();
        self.state.analytics_operations.shutdown();
    }

    fn open_store(&self) -> anyhow::Result<tendi_core::storage::Store> {
        if let Some(reason) = self.storage_degraded_reason() {
            return Err(anyhow::anyhow!("database is degraded: {reason}"));
        }
        let result = tendi_core::storage::Store::open(&self.state.database_path);
        match result {
            Ok(store) => Ok(store),
            Err(error) if tendi_core::storage::is_database_recovery_error(&error) => {
                if self.recover_storage_cause(&error) {
                    tendi_core::storage::Store::open(&self.state.database_path)
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }

    fn storage_degraded_reason(&self) -> Option<String> {
        self.state
            .storage_recovery
            .state
            .lock()
            .ok()
            .and_then(|state| {
                state.degraded.then(|| {
                    state
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "database recovery failed".to_string())
                })
            })
    }

    fn is_storage_degraded(&self) -> bool {
        self.storage_degraded_reason().is_some()
    }

    fn recover_storage_cause(&self, error: &anyhow::Error) -> bool {
        self.recover_storage_inner(
            error.to_string(),
            tendi_core::storage::sqlite_error_diagnostic(error),
            None,
        )
    }

    fn recover_storage_inner(
        &self,
        reason: String,
        sqlite_error: Option<String>,
        operation: Option<&str>,
    ) -> bool {
        let now = Instant::now();
        let recovery = &self.state.storage_recovery;
        let transient_failure = storage_recovery_failure_is_transient(&reason);
        let Ok(mut state) = recovery.state.lock() else {
            tendi_core::logging::global().error(
                "database recovery state is unavailable",
                json!({ "reason": reason }),
            );
            return false;
        };
        if state.degraded {
            return false;
        }
        if !state.last_succeeded
            && state
                .last_completed_at
                .is_some_and(|completed_at| completed_at + DATABASE_RECOVERY_FAILURE_COOLDOWN > now)
        {
            return false;
        }
        if state.in_progress {
            let deadline = now + DATABASE_RECOVERY_WAIT;
            while state.in_progress {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return false;
                }
                let Ok((next, _)) = recovery.changed.wait_timeout(state, remaining) else {
                    return false;
                };
                state = next;
            }
            return state.last_succeeded
                && state
                    .last_completed_at
                    .is_some_and(|completed_at| completed_at >= now);
        }
        if state.last_succeeded
            && state
                .last_completed_at
                .is_some_and(|completed_at| completed_at + DATABASE_RECOVERY_SUCCESS_COOLDOWN > now)
        {
            return true;
        }
        state.in_progress = true;
        drop(state);

        tendi_core::logging::global().warn(
            "database connection recovery started",
            json!({
                "database": self.state.database_path,
                "reason": reason,
                "sqliteError": sqlite_error,
                "operation": operation,
                "files": tendi_core::storage::database_file_diagnostics(&self.state.database_path),
            }),
        );
        let started = Instant::now();
        let result = tendi_core::storage::recover_database(&self.state.database_path);
        let Ok(mut state) = recovery.state.lock() else {
            return result.is_ok();
        };
        state.in_progress = false;
        state.last_completed_at = Some(Instant::now());
        state.last_succeeded = result.is_ok();
        state.degraded = result.is_err() && !transient_failure;
        state.last_error = result.as_ref().err().map(ToString::to_string);
        recovery.changed.notify_all();
        match result {
            Ok(()) => {
                tendi_core::logging::global().info(
                    "database connection recovery completed",
                    json!({
                        "database": self.state.database_path,
                        "durationMs": started.elapsed().as_secs_f64() * 1000.0,
                    }),
                );
                true
            }
            Err(error) => {
                tendi_core::logging::global().error(
                    "database connection recovery failed",
                    json!({
                        "database": self.state.database_path,
                        "durationMs": started.elapsed().as_secs_f64() * 1000.0,
                        "state": "degraded",
                        "error": error.to_string(),
                        "operation": operation,
                        "sqliteError": tendi_core::storage::sqlite_error_diagnostic(&error),
                        "files": tendi_core::storage::database_file_diagnostics(&self.state.database_path),
                    }),
                );
                false
            }
        }
    }

    fn recover_storage_error(&self, error: &DaemonError) -> bool {
        self.recover_storage_error_for(error, None)
    }

    fn recover_storage_error_for(&self, error: &DaemonError, operation: Option<&str>) -> bool {
        let recoverable = error
            .data
            .as_ref()
            .and_then(|data| data.get("recovery"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if recoverable {
            return self.recover_storage_inner(error.message.clone(), None, operation);
        }
        false
    }

    fn is_shutting_down(&self) -> bool {
        self.lifecycle.is_shutting_down()
    }

    pub fn cwd(&self) -> &Path {
        &self.state.cwd
    }

    pub fn subscribe_events(&self) -> DaemonEventSubscription {
        self.state.events.subscribe()
    }

    fn emit_event(&self, event: &str, payload: runtime_schema::RuntimeEventPayload) {
        if event != payload.event_name() {
            tendi_core::logging::global().error(
                "runtime event name does not match payload",
                json!({ "event": event, "payloadEvent": payload.event_name() }),
            );
            return;
        }
        let payload = payload.into_json();
        let scope_key = daemon_scope_key(self).ok();
        let domain = event_projection_domain(event, &payload);
        let revision = payload
            .get("revision")
            .and_then(Value::as_u64)
            .or_else(|| payload.get("projectionRevision").and_then(Value::as_u64));
        self.state.events.publish_with_metadata(
            event,
            payload,
            scope_key.map(|scope| scope.as_str().to_string()),
            domain,
            None,
            None,
            revision,
            None,
        );
    }

    fn emit_revisioned_event(
        &self,
        event: &str,
        scope_key: &tendi_core::ScopeKey,
        domain: &str,
        operation_id: &tendi_core::OperationId,
        base_revision: tendi_core::Revision,
        revision: tendi_core::Revision,
        source_version: Option<&tendi_core::SourceVersion>,
        payload: runtime_schema::RuntimeEventPayload,
    ) {
        if event != payload.event_name() {
            tendi_core::logging::global().error(
                "runtime event name does not match payload",
                json!({ "event": event, "payloadEvent": payload.event_name() }),
            );
            return;
        }
        self.state.events.publish_revisioned(
            event,
            payload.into_json(),
            scope_key,
            domain,
            operation_id,
            base_revision,
            revision,
            source_version,
        );
    }

    fn execute_method(&self, method: &str, params: &Value) -> Result<Value, DaemonError> {
        let Some(workload) = request_scheduler::workload_for_request(method, params) else {
            return self.dispatch(method, params);
        };
        let trace_skill_change = matches!(
            method,
            "skills_update" | "skills_update_many" | "skills_refresh" | "skills_updates"
        );
        let started = Instant::now();

        let operation_id = tendi_core::OperationId::new(format!(
            "rpc-{}-{}",
            method,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
        .map_err(|error| internal_error(error.to_string()))?;
        let daemon = self.clone();
        let method = method.to_string();
        let params = params.clone();
        let journal_operation = should_record_runtime_operation(&method, &params);
        let journal_operation_id = operation_id.clone();
        if tendi_core::logging::global().debug_enabled() {
            tendi_core::logging::global().debug(
                "runtime operation request",
                json!({
                    "operationId": operation_id.as_str(),
                    "method": &method,
                    "journalOperation": journal_operation,
                    "dryRun": params.get("dryRun").and_then(Value::as_bool),
                    "skillCount": params.get("skillIds").and_then(Value::as_array).map(Vec::len),
                    "hasPreviewId": params.get("previewId").is_some(),
                }),
            );
        }
        if trace_skill_change {
            tendi_core::logging::global().info(
                "skill runtime operation started",
                json!({
                    "operationId": operation_id.as_str(),
                    "method": &method,
                    "workload": format!("{workload:?}"),
                    "dryRun": params.get("dryRun").and_then(Value::as_bool),
                    "skillCount": params.get("skillIds").and_then(Value::as_array).map(Vec::len),
                    "hasPreviewId": params.get("previewId").is_some(),
                }),
            );
        }
        let admission_daemon = self.clone();
        let admission_method = method.clone();
        let admission_params = params.clone();
        let execution_method = method.clone();
        let result = match self.state.requests.execute_class(
            workload,
            operation_id.clone(),
            admission_daemon.prepare_rpc_step(
                admission_method,
                admission_params,
                workload,
                Box::new(move |prepared: Option<rpc_admission::PreparedExecute>| {
                    let journal_store = if journal_operation {
                        let journal_scope = daemon_scope_key(&daemon).ok();
                        journal_scope.as_ref().and_then(|scope| {
                            let store = daemon.open_store().ok()?;
                            let input_revision =
                                runtime_operation_input_revision(&store, scope, &execution_method);
                            let record = tendi_core::OperationRecord {
                                operation_id: journal_operation_id.clone(),
                                kind: tendi_core::OperationKind::Projection,
                                scope_key: scope.clone(),
                                status: tendi_core::OperationStatus::Running,
                                input_revision,
                                source_version: None,
                                checkpoint_json: None,
                                error: None,
                            };
                            store.record_operation(&record).map_err(core_error).ok()?;
                            Some(store)
                        })
                    } else {
                        None
                    };
                    let result = match prepared {
                        Some(run) => run(),
                        None => daemon.dispatch(&execution_method, &params),
                    };
                    if let Some(store) = journal_store {
                        let (status, error) = match &result {
                            Ok(_) => (tendi_core::OperationStatus::Committed, None),
                            Err(error) => (
                                tendi_core::OperationStatus::Failed,
                                Some(error.message.as_str()),
                            ),
                        };
                        let _ = store
                            .update_operation(&journal_operation_id, status, None, error)
                            .map_err(core_error);
                    }
                    result
                }),
            ),
        ) {
            Ok(result) => result,
            Err(error) => {
                let error = internal_error(format!(
                    "request execution capacity is unavailable: {error:?}"
                ));
                if trace_skill_change {
                    tendi_core::logging::global().error(
                        "skill runtime operation admission failed",
                        json!({
                            "operationId": operation_id.as_str(),
                            "method": &method,
                            "durationMs": started.elapsed().as_secs_f64() * 1000.0,
                            "error": &error.message,
                        }),
                    );
                }
                return Err(error);
            }
        };

        if trace_skill_change {
            let level = if result.is_ok() { "info" } else { "error" };
            let fields = json!({
                "operationId": operation_id.as_str(),
                "method": &method,
                "durationMs": started.elapsed().as_secs_f64() * 1000.0,
                "succeeded": result.is_ok(),
            });
            if level == "info" {
                tendi_core::logging::global().info("skill runtime operation completed", fields);
            } else {
                tendi_core::logging::global().error("skill runtime operation failed", fields);
            }
        }

        result
    }

    /// JSON-RPC 2.0 is the only daemon wire envelope.
    pub fn handle_json_rpc(&self, value: Value) -> Value {
        let id = value
            .as_object()
            .and_then(|object| object.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let Some(object) = value.as_object() else {
            return rpc_error_response(
                id,
                -32600,
                "INVALID_REQUEST",
                "request must be an object",
                None,
            );
        };
        let allowed = ["jsonrpc", "id", "method", "params"];
        if object.keys().any(|key| !allowed.contains(&key.as_str())) {
            return rpc_error_response(
                id,
                -32600,
                "INVALID_REQUEST",
                "unknown JSON-RPC request field",
                None,
            );
        }
        let request = match serde_json::from_value::<runtime_schema::JsonRpcRequest>(value) {
            Ok(request) => request,
            Err(error) => {
                return rpc_error_response(id, -32600, "INVALID_REQUEST", &error.to_string(), None);
            }
        };
        if request.jsonrpc != "2.0" {
            return rpc_error_response(id, -32600, "INVALID_REQUEST", "jsonrpc must be 2.0", None);
        }
        if !valid_json_rpc_id(&request.id) {
            return rpc_error_response(
                Value::Null,
                -32600,
                "INVALID_REQUEST",
                "id must be a string, integer, or null",
                None,
            );
        }
        if !request.params.is_object() {
            return rpc_error_response(
                id,
                -32602,
                "INVALID_PARAMS",
                "params must be an object",
                None,
            );
        }
        let Some(metadata) = runtime_schema::command_metadata(&request.method) else {
            return rpc_error_response(
                id,
                -32601,
                "METHOD_NOT_FOUND",
                &format!("unsupported daemon method: {}", request.method),
                None,
            );
        };
        if metadata.owner != runtime_schema::Owner::Daemon {
            return rpc_error_response(
                id,
                -32004,
                "UNSUPPORTED_TRANSPORT",
                "method is not owned by the daemon",
                None,
            );
        }
        if let Err(message) = runtime_schema::validate_request(&request.method, &request.params) {
            return rpc_error_response(id, -32602, "INVALID_PARAMS", &message, None);
        }

        let operation_started = Instant::now();
        let operation_result = self.execute_method(&request.method, &request.params);
        let operation_duration_ms = operation_started.elapsed().as_secs_f64() * 1000.0;
        if operation_duration_ms >= 100.0
            || operation_result.is_err()
            || metadata.execution == runtime_schema::Execution::Write
        {
            let fields = json!({
                "requestId": request.id.clone(),
                "method": &request.method,
                "durationMs": operation_duration_ms,
                "succeeded": operation_result.is_ok(),
                "execution": format!("{:?}", metadata.execution),
                "scheduled": request_scheduler::workload_for_request(&request.method, &request.params).is_some(),
            });
            if operation_result.is_ok() {
                tendi_core::logging::global().info("runtime operation completed", fields);
            } else {
                tendi_core::logging::global().warn("runtime operation failed", fields);
            }
        }

        match operation_result {
            Ok(result) => {
                if let Err(message) = runtime_schema::validate_result(&request.method, &result) {
                    return rpc_error_response(
                        request.id.clone(),
                        -32005,
                        "CONTRACT_VIOLATION",
                        &message,
                        None,
                    );
                }
                serde_json::to_value(runtime_schema::JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: Some(result),
                    error: None,
                })
                .expect("JSON-RPC response serializes")
            }
            Err(error) => {
                let numeric_code = rpc_error_code(&error.code);
                let data = runtime_schema::JsonRpcErrorData {
                    kind: error.code,
                    details: error.data,
                };
                serde_json::to_value(runtime_schema::JsonRpcResponse {
                    jsonrpc: "2.0".to_string(),
                    id: request.id,
                    result: None,
                    error: Some(runtime_schema::JsonRpcError {
                        code: numeric_code,
                        message: error.message,
                        data: Some(data),
                    }),
                })
                .expect("JSON-RPC error serializes")
            }
        }
    }

    fn dispatch(&self, command: &str, args: &Value) -> Result<Value, DaemonError> {
        let result = runtime_dispatch!(self, command, args);
        if let Err(error) = &result {
            let read_command = runtime_schema::command_metadata(command)
                .is_some_and(|metadata| metadata.execution == runtime_schema::Execution::Read);
            if read_command && self.recover_storage_error_for(error, Some(command)) {
                let retry = runtime_dispatch!(self, command, args);
                if let Err(error) = &retry {
                    self.recover_storage_error_for(error, Some(command));
                }
                return retry;
            }
            self.recover_storage_error_for(error, Some(command));
        }
        result
    }

    /// Retry only the pure projection merge. Filesystem changes and network
    /// probes have already completed and are never replayed by this loop.
    fn merge_projection<T, Merge, Save>(
        &self,
        domain: &str,
        mut merge: Merge,
        save: Save,
    ) -> Result<T, DaemonError>
    where
        T: serde::de::DeserializeOwned,
        Merge: FnMut(T) -> Result<T, DaemonError>,
        Save: Fn(
            &tendi_core::storage::Store,
            &Path,
            &T,
            tendi_core::Revision,
        ) -> anyhow::Result<bool>,
    {
        let store = self.open_store().map_err(core_error)?;
        for _ in 0..16 {
            let (revision, current) = store
                .read_cached_projection_with_revision::<T>(domain, &self.state.cwd)
                .map_err(core_error)?;
            let current = current.ok_or_else(|| {
                conflict_error(format!(
                    "{domain} projection is unavailable; refresh before applying changes"
                ))
            })?;
            // A stale head can point to a snapshot preceding some other file
            // change. Refresh that entire base before merging this operation;
            // otherwise a partial merge would incorrectly mark it all fresh.
            let current = if store
                .projection_status(domain, &self.state.cwd)
                .map_err(core_error)?
                != tendi_core::storage::ProjectionStatus::Fresh
            {
                self.prepare_projection_base::<T>(&store, domain)?
            } else {
                current
            };
            let updated = merge(current)?;
            if save(&store, &self.state.cwd, &updated, revision).map_err(core_error)? {
                return Ok(updated);
            }
        }
        Err(conflict_error(format!(
            "{domain} projection kept changing; refresh and retry"
        )))
    }

    fn prepare_projection_base<T: serde::de::DeserializeOwned>(
        &self,
        store: &tendi_core::storage::Store,
        domain: &str,
    ) -> Result<T, DaemonError> {
        let roots = Self::registered_project_roots(store).map_err(core_error)?;
        let value = match domain {
            "skills" => serde_json::to_value(
                tendi_core::skills::scan_skills_for_project_roots_with_store(
                    &self.state.cwd,
                    store,
                    &roots,
                )
                .map_err(core_error)?,
            ),
            "rules" => serde_json::to_value(
                tendi_core::rules::scan_rules_for_project_roots(&self.state.cwd, &roots)
                    .map_err(core_error)?,
            ),
            "hooks" => serde_json::to_value(
                tendi_core::hooks::scan_hooks_for_project_roots(&self.state.cwd, &roots)
                    .map_err(core_error)?,
            ),
            "mcp" => serde_json::to_value(
                tendi_core::mcp::scan_mcp_for_project_roots(&self.state.cwd, &roots)
                    .map_err(core_error)?,
            ),
            _ => {
                return Err(internal_error(format!(
                    "unsupported projection merge: {domain}"
                )));
            }
        }
        .map_err(internal_error)?;
        serde_json::from_value(value).map_err(internal_error)
    }

    fn read_cached_projection<T>(&self, domain: &'static str) -> Result<Option<T>, DaemonError>
    where
        T: serde::de::DeserializeOwned,
    {
        let started = Instant::now();
        let cwd = self.state.cwd.clone();
        let store = self.open_store().map_err(core_error)?;
        let open_ms = started.elapsed().as_secs_f64() * 1000.0;
        let cached = store
            .read_cached_projection(domain, &cwd)
            .map_err(core_error)?;
        let read_ms = started.elapsed().as_secs_f64() * 1000.0 - open_ms;
        let status = store.projection_status(domain, &cwd).map_err(core_error)?;
        let status_ms = started.elapsed().as_secs_f64() * 1000.0 - open_ms - read_ms;
        if status != tendi_core::storage::ProjectionStatus::Fresh {
            self.schedule_projection_refresh(domain);
        }
        let total_ms = started.elapsed().as_secs_f64() * 1000.0;
        if total_ms >= 100.0 {
            tendi_core::logging::global().info(
                "cached projection read completed",
                json!({
                    "domain": domain,
                    "openMs": open_ms,
                    "readMs": read_ms,
                    "statusMs": status_ms,
                    "scheduleMs": total_ms - open_ms - read_ms - status_ms,
                    "totalMs": total_ms,
                    "cached": cached.is_some(),
                    "status": format!("{status:?}"),
                }),
            );
        }
        Ok(cached)
    }

    fn schedule_projection_refresh(&self, domain: &'static str) {
        if !self.state.background_enabled || self.is_shutting_down() {
            return;
        }
        let should_schedule = self
            .state
            .projection_refreshes
            .lock()
            .map(|mut refreshes| refreshes.insert(domain.to_string()))
            .unwrap_or(false);
        if !should_schedule {
            return;
        }

        let operation_id = match tendi_core::OperationId::new(format!(
            "projection-refresh-{domain}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )) {
            Ok(operation_id) => operation_id,
            Err(error) => {
                self.clear_projection_refresh(domain);
                tendi_core::logging::global().error(
                    "projection refresh operation id is invalid",
                    json!({ "domain": domain, "error": error.to_string() }),
                );
                return;
            }
        };
        let daemon = self.clone();
        let cleanup_daemon = self.clone();
        let cleanup = rpc_admission::Cleanup(Some(Box::new(move || {
            cleanup_daemon.clear_projection_refresh(domain);
        })));
        let store = match self.open_store() {
            Ok(store) => store,
            Err(error) => {
                self.clear_projection_refresh(domain);
                tendi_core::logging::global().warn(
                    "projection refresh store unavailable",
                    json!({ "domain": domain, "error": error.to_string() }),
                );
                return;
            }
        };
        let projection_key = if domain == "skills" {
            tendi_core::coordination::shared_projection_key(domain)
        } else {
            tendi_core::coordination::projection_key(domain, &self.state.cwd)
        };
        let resources = vec![tendi_core::coordination::ResourceRequest::named(
            if domain == "sessions" {
                store.session_database_path()
            } else {
                store.path()
            },
            projection_key,
        )];
        let workload = if domain == "mcp" {
            request_scheduler::Workload::ExternalIo
        } else {
            request_scheduler::Workload::Compute
        };
        let queued_at = Instant::now();
        let step = request_scheduler::Step::acquire(workload, resources, move || {
            let _cleanup = cleanup;
            let queue_duration = queued_at.elapsed();
            let refresh_started = Instant::now();
            let result = daemon.refresh_projection_domain(domain);
            tendi_core::logging::global().info(
                "projection refresh completed",
                json!({
                    "domain": domain,
                    "queueMs": queue_duration.as_secs_f64() * 1000.0,
                    "refreshMs": refresh_started.elapsed().as_secs_f64() * 1000.0,
                    "succeeded": result.is_ok(),
                    "changed": result.as_ref().ok(),
                    "error": result.as_ref().err().map(|error| error.message.as_str()),
                }),
            );
            match result {
                Ok(true) => daemon.emit_event(
                    PROJECTION_CHANGED_EVENT,
                    runtime_event(
                        PROJECTION_CHANGED_EVENT,
                        json!({ "domain": domain, "error": Value::Null }),
                    ),
                ),
                Ok(false) => {}
                Err(error) => daemon.emit_event(
                    PROJECTION_CHANGED_EVENT,
                    runtime_event(
                        PROJECTION_CHANGED_EVENT,
                        json!({ "domain": domain, "error": error.message }),
                    ),
                ),
            }
            Ok(request_scheduler::Step::Complete(()))
        });
        if self
            .state
            .requests
            .submit(operation_id, step, Arc::new(AtomicBool::new(false)))
            .is_err()
        {
            self.clear_projection_refresh(domain);
            tendi_core::logging::global().warn(
                "projection refresh queue is full",
                json!({ "domain": domain }),
            );
        }
    }

    fn clear_projection_refresh(&self, domain: &str) {
        if let Ok(mut refreshes) = self.state.projection_refreshes.lock() {
            refreshes.remove(domain);
        }
    }

    fn skill_reconciliation_retry_ready(&self, workspace: &Path) -> bool {
        let workspace = tendi_core::storage::canonical_workspace_root(workspace);
        self.state
            .skill_reconciliation_backoff
            .lock()
            .map(|backoff| {
                backoff
                    .get(&workspace)
                    .map(|state| !state.blocked_until_event && Instant::now() >= state.retry_at)
                    .unwrap_or(true)
            })
            .unwrap_or(false)
    }

    fn record_skill_reconciliation_failure(&self, workspace: &Path, error: &str) {
        let workspace = tendi_core::storage::canonical_workspace_root(workspace);
        let Ok(mut backoffs) = self.state.skill_reconciliation_backoff.lock() else {
            tendi_core::logging::global().error(
                "skill reconciliation failure backoff unavailable",
                json!({ "workspace": workspace, "error": error }),
            );
            return;
        };
        let state =
            backoffs
                .entry(workspace.clone())
                .or_insert_with(|| SkillReconciliationBackoff {
                    retry_at: Instant::now(),
                    delay: SKILL_RECONCILIATION_RETRY_INITIAL,
                    failure_count: 0,
                    blocked_until_event: false,
                });
        state.failure_count = state.failure_count.saturating_add(1);
        state.blocked_until_event = error.contains("failed to parse ");
        let delay = state.delay;
        state.retry_at = Instant::now() + delay;
        state.delay = std::cmp::min(delay.saturating_mul(2), SKILL_RECONCILIATION_RETRY_MAX);
        tendi_core::logging::global().error(
            "skill reconciliation failed; retry backed off",
            json!({
                "workspace": workspace,
                "error": error,
                "failureCount": state.failure_count,
                "retryInMs": delay.as_secs_f64() * 1000.0,
                "blockedUntilEvent": state.blocked_until_event,
            }),
        );
    }

    fn clear_skill_reconciliation_backoff(&self, workspace: &Path) {
        let workspace = tendi_core::storage::canonical_workspace_root(workspace);
        if let Ok(mut backoffs) = self.state.skill_reconciliation_backoff.lock() {
            backoffs.remove(&workspace);
        }
    }

    fn refresh_projection_domain(&self, domain: &str) -> Result<bool, DaemonError> {
        match domain {
            "agents" => {
                self.agents_projection()?;
            }
            "skills" => {
                self.skill_projection()?;
            }
            "rules" => {
                self.rules_projection()?;
            }
            "hooks" => {
                self.hooks_projection()?;
            }
            "mcp" => {
                self.refresh_mcp_projection()?;
            }
            _ => {
                return Err(invalid_argument(format!(
                    "unsupported projection domain: {domain}"
                )));
            }
        }
        Ok(true)
    }

    fn ensure_projection<T, Ready, Refresh>(
        &self,
        domain: &str,
        ready: Ready,
        mut refresh: Refresh,
    ) -> Result<T, DaemonError>
    where
        Ready: Fn(&tendi_core::storage::Store) -> anyhow::Result<Option<T>>,
        Refresh: FnMut(&tendi_core::storage::Store, tendi_core::Revision) -> anyhow::Result<T>,
    {
        for _ in 0..16 {
            let store = self.open_store().map_err(core_error)?;
            if let Some(value) = ready(&store).map_err(core_error)? {
                return Ok(value);
            }
            let scope = daemon_scope_key(self)?;
            let revision = store
                .projection_head(&scope, domain)
                .map_err(core_error)?
                .map(|head| head.revision)
                .unwrap_or(tendi_core::Revision::new(0));
            match refresh(&store, revision) {
                Err(error) if error.to_string() == "projection changed during preparation" => {
                    continue;
                }
                result => return result.map_err(core_error),
            }
        }
        Err(internal_error(format!(
            "{domain} projection changed repeatedly during preparation"
        )))
    }

    fn registered_project_roots(
        store: &tendi_core::storage::Store,
    ) -> anyhow::Result<Vec<PathBuf>> {
        Ok(store
            .list_projects()?
            .into_iter()
            .map(|project| project.root_path)
            .collect())
    }

    fn agents_projection(&self) -> Result<tendi_core::agents::AgentScan, DaemonError> {
        let cwd = self.state.cwd.clone();
        self.ensure_projection(
            "agents",
            |store| store.list_agents_for_workspace(&cwd),
            |store, revision| {
                let report = tendi_core::agents::scan_agents(&cwd)?;
                anyhow::ensure!(
                    store.save_agents_for_workspace_if_revision(&cwd, &report, revision)?,
                    "projection changed during preparation"
                );
                Ok(report)
            },
        )
    }

    fn agents_list(&self) -> Result<runtime_schema::AgentRecordList, DaemonError> {
        let report = self.read_cached_projection::<tendi_core::agents::AgentScan>("agents")?;
        serde_json::from_value(
            serde_json::to_value(report.map(|report| report.agents).unwrap_or_default())
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn scan(&self) -> Result<runtime_schema::ScanResponse, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        for domain in ["agents", "rules", "hooks", "mcp"] {
            store
                .invalidate_projection(domain, &self.state.cwd)
                .map_err(core_error)?;
        }
        let daemon = self.clone();
        let sessions = self
            .state
            .session_operations
            .execute(
                tendi_core::OperationId::new("scan-session-metadata").expect("static operation id"),
                move || {
                    let store = daemon.open_store()?;
                    let roots = store
                        .app_settings()?
                        .additional_session_roots
                        .into_iter()
                        .map(PathBuf::from)
                        .collect::<Vec<_>>();
                    let report = tendi_core::sessions::scan_sessions_with_additional_roots(
                        &daemon.state.cwd,
                        &roots,
                    )?;
                    let scope = daemon_scope_key(&daemon)
                        .map_err(|error| anyhow::anyhow!(error.message))?;
                    store.apply_session_delta_and_resolve_projects_for_scope(
                        &scope,
                        &report.sessions,
                    )?;
                    Ok(report)
                },
            )
            .map_err(|error| internal_error(format!("session scan admission failed: {error:?}")))?
            .map_err(core_error)?;
        let report = tendi_core::ScanReport {
            agents: self.agents_projection()?,
            skills: self.scan_and_persist()?,
            sessions,
            rules: self.rules_projection()?,
            hooks: self.hooks_projection()?,
            mcp: self.mcp_projection()?,
        };
        let mut response: runtime_schema::ScanResponse = serde_json::from_value(
            serde_json::to_value(report.into_legacy()).map_err(internal_error)?,
        )
        .map_err(internal_error)?;
        response
            .sessions
            .sessions
            .iter_mut()
            .for_each(enrich_session_resume_capabilities);
        Ok(response)
    }

    fn bundled_skill_status(
        &self,
    ) -> Result<runtime_schema::BundledSkillStatusResponse, DaemonError> {
        serde_json::from_value(
            serde_json::to_value(
                tendi_core::bundled_skill::status(tendi_core::AgentKind::Shared)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn bundled_skill_install(
        &self,
        request: runtime_schema::BundledSkillInstallRequest,
    ) -> Result<runtime_schema::BundledSkillInstallResponse, DaemonError> {
        let agent = bundled_skill_agent(request.agent);
        let overwrite = request.overwrite.unwrap_or(false);
        let before = self.skill_projection_for_mutation()?;
        let report =
            tendi_core::bundled_skill::install(agent, overwrite, false).map_err(core_error)?;
        let skill_path = PathBuf::from(&report.status.target);
        let refresh_ids = Vec::new();
        let refreshed =
            self.refresh_skill_projection(before, &refresh_ids, std::slice::from_ref(&skill_path))?;
        let updated = skills_matching_paths(&refreshed.skills, std::slice::from_ref(&skill_path));
        let mut value = serde_json::to_value(report).map_err(internal_error)?;
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "updated".to_string(),
                serde_json::to_value(updated).map_err(internal_error)?,
            );
        }
        serde_json::from_value(value).map_err(internal_error)
    }

    fn bundled_skill_remove(
        &self,
    ) -> Result<runtime_schema::BundledSkillRemoveResponse, DaemonError> {
        serde_json::from_value(
            serde_json::to_value(
                tendi_core::bundled_skill::remove(tendi_core::AgentKind::Shared)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn bundled_skill_prompt_dismiss(
        &self,
    ) -> Result<runtime_schema::BundledSkillPromptDismissResponse, DaemonError> {
        tendi_core::bundled_skill::dismiss_prompt().map_err(core_error)?;
        Ok(None)
    }

    fn terminal_apps_list(&self) -> Result<runtime_schema::TerminalAppRecordList, DaemonError> {
        fn app_available(paths: &[&str]) -> bool {
            paths.iter().any(|path| Path::new(path).exists())
        }
        fn command_available(name: &str) -> bool {
            let in_path = std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
            });
            in_path
                || std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .is_some_and(|home| home.join(".superset/bin").join(name).is_file())
        }

        let apps = vec![
            runtime_schema::TerminalAppRecord {
                id: "auto".to_string(),
                label: "Auto".to_string(),
                available: true,
            },
            runtime_schema::TerminalAppRecord {
                id: "terminal".to_string(),
                label: "Terminal".to_string(),
                available: app_available(&[
                    "/System/Applications/Utilities/Terminal.app",
                    "/Applications/Utilities/Terminal.app",
                ]),
            },
            runtime_schema::TerminalAppRecord {
                id: "iterm".to_string(),
                label: "iTerm".to_string(),
                available: app_available(&["/Applications/iTerm.app", "/Applications/iTerm2.app"]),
            },
            runtime_schema::TerminalAppRecord {
                id: "ghostty".to_string(),
                label: "Ghostty".to_string(),
                available: app_available(&["/Applications/Ghostty.app"]),
            },
            runtime_schema::TerminalAppRecord {
                id: "warp".to_string(),
                label: "Warp".to_string(),
                available: app_available(&["/Applications/Warp.app"]),
            },
            runtime_schema::TerminalAppRecord {
                id: "orca".to_string(),
                label: "Orca".to_string(),
                available: app_available(&["/Applications/Orca.app"]),
            },
            runtime_schema::TerminalAppRecord {
                id: "rex-beta".to_string(),
                label: "Rex Beta".to_string(),
                available: Path::new(
                    "/Applications/Rex Beta.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex",
                )
                .is_file(),
            },
            runtime_schema::TerminalAppRecord {
                id: "superset".to_string(),
                label: "Superset".to_string(),
                available: app_available(&["/Applications/Superset.app"])
                    && command_available("superset"),
            },
        ];
        Ok(apps)
    }

    fn sessions_ownership_snapshot(
        &self,
    ) -> Result<runtime_schema::SessionOwnershipSnapshot, DaemonError> {
        self.state
            .session_ownership
            .snapshot
            .lock()
            .map(|snapshot| snapshot.clone())
            .map_err(|_| internal_error("session ownership snapshot is unavailable"))
    }

    fn sessions_snapshot(&self) -> Result<runtime_schema::SessionSnapshot, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let (revision, scan) = store
            .session_snapshot_for_scope(&scope_key)
            .map_err(core_error)?;
        let revision = revision.value();
        let payload = scan
            .sessions
            .into_iter()
            .map(session_record_runtime_value)
            .collect::<Vec<_>>();
        Ok(runtime_schema::SessionSnapshot {
            scope_key: scope_key.as_str().to_string(),
            domain: "sessions".to_string(),
            revision,
            schema_version: 1,
            snapshot_id: format!("sessions:{}:{}", scope_key, revision),
            payload,
        })
    }

    fn sessions_list(
        &self,
        request: runtime_schema::SessionsListRequest,
    ) -> Result<runtime_schema::SessionsListResponse, DaemonError> {
        let archive_filter = session_archive_filter_from_request(request.archive_filter);
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let search_scopes = request
            .search_scopes
            .map(|scopes| tendi_core::transcript::TranscriptSearchScopes {
                user: scopes.user,
                assistant: scopes.assistant,
                system: scopes.system,
                tool: scopes.tool,
            })
            .unwrap_or_else(tendi_core::transcript::TranscriptSearchScopes::session_search_default);
        let (revision, page) = store
            .session_page_with_revision_for_scope_with_filters(
                &scope_key,
                tendi_core::storage::SessionListQuery {
                    query: request.query,
                    agent: request.agent.map(agent_kind_from_request),
                    sort_key: session_list_sort_key(request.sort_key),
                    sort_direction: session_list_sort_direction(request.sort_direction),
                    group_by: request.group_by.map(session_list_sort_key),
                    page: usize::try_from(request.page)
                        .map_err(|_| invalid_argument("session list page is too large"))?,
                    page_size: usize::try_from(request.page_size)
                        .map_err(|_| invalid_argument("session list page size is too large"))?,
                    show_child_sessions: request.show_child_sessions,
                    selected_project_keys: request.selected_project_keys,
                    locate: request.locate.map(session_identity_from_request),
                },
                tendi_core::storage::SessionListFilters {
                    started_after: request.started_after,
                    search_scopes,
                    archive_filter,
                },
            )
            .map_err(core_error)?;
        let mut value = serde_json::to_value(page).map_err(internal_error)?;
        value["revision"] = json!(revision.value());
        let mut response: runtime_schema::SessionsListResponse = serde_json::from_value(value)
            .map_err(|error| {
                DaemonError::new(
                    "CONTRACT_VIOLATION",
                    format!("session list encode failed: {error}"),
                )
            })?;
        response
            .rows
            .iter_mut()
            .for_each(enrich_session_resume_capabilities);
        Ok(response)
    }

    fn sessions_scan_start(&self) -> Result<runtime_schema::SessionScanStartResponse, DaemonError> {
        let watcher_started = Instant::now();
        let additional_session_roots = {
            let store = self.open_store().map_err(core_error)?;
            store
                .app_settings()
                .map_err(core_error)?
                .additional_session_roots
                .into_iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        };
        let settings_ms = watcher_started.elapsed().as_secs_f64() * 1000.0;
        let plan_started = Instant::now();
        let watch_plan =
            tendi_core::sessions::session_watch_plan(&self.state.cwd, &additional_session_roots);
        let plan_ms = plan_started.elapsed().as_secs_f64() * 1000.0;
        let registration_started = Instant::now();
        self.configure_session_watcher(&watch_plan)?;
        tendi_core::logging::global().info(
            "session watcher configured",
            json!({
                "settingsMs": settings_ms,
                "planMs": plan_ms,
                "registrationMs": registration_started.elapsed().as_secs_f64() * 1000.0,
                "targetCount": watch_plan.targets.len(),
                "dynamicRootCount": watch_plan.dynamic_roots.len(),
            }),
        );
        let runtime = &self.state.session_runtime;
        if runtime.scan_running.load(Ordering::SeqCst) {
            return Ok(session_scan_start_response(
                runtime.generation.load(Ordering::SeqCst),
                false,
            ));
        }
        let observed_revision = runtime.watch_revision.load(Ordering::Acquire);
        let completed_revision = runtime.completed_revision.load(Ordering::Acquire);
        let current_generation = runtime.generation.load(Ordering::SeqCst);
        if session_scan_is_current(current_generation, observed_revision, completed_revision) {
            return Ok(session_scan_start_response(current_generation, false));
        }
        if runtime
            .scan_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(session_scan_start_response(
                runtime.generation.load(Ordering::SeqCst),
                false,
            ));
        }
        let generation = runtime.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let scan_revision = observed_revision;
        let scope_key = daemon_scope_key(self)?;
        let store = self.open_store().map_err(core_error)?;
        let input_revision = store
            .projection_head(&scope_key, "sessions")
            .map_err(core_error)?
            .map(|head| head.revision.value())
            .unwrap_or(0);
        let operation_id = tendi_core::OperationId::new(format!("session-scan-{generation}"))
            .map_err(|error| core_error(anyhow::anyhow!(error)))?;
        let operation_scope = scope_key;
        let operation_id_for_job = operation_id.clone();
        let operation_scope_for_job = operation_scope.clone();
        let daemon = self.clone();
        if let Err(error) = self.state.session_operations.submit(operation_id, move || {
            if let Ok(store) = daemon.open_store() {
                let _ = store
                    .record_operation(&tendi_core::OperationRecord {
                        operation_id: operation_id_for_job.clone(),
                        kind: tendi_core::OperationKind::Scan,
                        scope_key: operation_scope_for_job.clone(),
                        status: tendi_core::OperationStatus::Queued,
                        input_revision: tendi_core::Revision::new(input_revision),
                        source_version: None,
                        checkpoint_json: None,
                        error: None,
                    })
                    .map_err(core_error);
                let _ = store
                    .update_operation(
                        &operation_id_for_job,
                        tendi_core::OperationStatus::Running,
                        None,
                        None,
                    )
                    .map_err(core_error);
            }
            let result = run_session_scan(
                &daemon,
                generation,
                &additional_session_roots,
                &operation_id_for_job,
            );
            let operation_error = result.as_ref().err().map(|error| error.message.clone());
            if let Err(error) = &result {
                tendi_core::logging::global().error(
                    "session scan failed",
                    json!({
                        "generation": generation,
                        "code": &error.code,
                        "error": &error.message,
                    }),
                );
            }
            if let Ok(store) = daemon.open_store() {
                let status = if result.is_ok() {
                    tendi_core::OperationStatus::Committed
                } else {
                    tendi_core::OperationStatus::Failed
                };
                let _ = store
                    .update_operation(
                        &operation_id_for_job,
                        status,
                        None,
                        operation_error.as_deref(),
                    )
                    .map_err(core_error);
            }
            if result.is_ok() {
                daemon
                    .state
                    .session_runtime
                    .completed_revision
                    .store(scan_revision, Ordering::Release);
            } else if let Err(error) = result {
                daemon.emit_event(
                    SESSION_SCAN_EVENT,
                    runtime_event(
                        SESSION_SCAN_EVENT,
                        json!({
                            "generation": generation,
                            "phase": "error",
                            "upserts": [],
                            "deleted": [],
                            "scanned": 0,
                            "complete": true,
                            "error": error.message,
                        }),
                    ),
                );
            }
            daemon
                .state
                .session_runtime
                .scan_running
                .store(false, Ordering::SeqCst);
        }) {
            runtime.scan_running.store(false, Ordering::SeqCst);
            return Err(internal_error(format!(
                "failed to queue session scan: {error:?}"
            )));
        }
        Ok(session_scan_start_response(generation, true))
    }

    fn sessions_search(
        &self,
        request: runtime_schema::SessionsSearchRequest,
    ) -> Result<runtime_schema::SessionSearchHitList, DaemonError> {
        let archive_filter = session_archive_filter_from_request(request.archive_filter);
        let candidates = request.candidates.map(|values| {
            values
                .into_iter()
                .map(session_identity_from_request)
                .collect::<Vec<_>>()
        });
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let search_scopes = request
            .search_scopes
            .map(|scopes| tendi_core::transcript::TranscriptSearchScopes {
                user: scopes.user,
                assistant: scopes.assistant,
                system: scopes.system,
                tool: scopes.tool,
            })
            .unwrap_or_else(tendi_core::transcript::TranscriptSearchScopes::session_search_default);
        let hits = store
            .search_sessions_for_scope_with_scopes_and_archive_filter(
                &scope_key,
                &request.query,
                candidates.as_deref(),
                &search_scopes,
                archive_filter,
            )
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(hits).map_err(internal_error)?).map_err(
            |error| {
                DaemonError::new(
                    "CONTRACT_VIOLATION",
                    format!("session search encode failed: {error}"),
                )
            },
        )
    }

    fn analytics_overview(
        &self,
        request: runtime_schema::AnalyticsOverviewRequest,
    ) -> Result<runtime_schema::AnalyticsOverview, DaemonError> {
        let agent = request.agent.as_deref().map(parse_agent).transpose()?;
        let days = request.days as u32;
        let rank_days = request.rank_days as u32;
        let end_date = request.end_date.as_deref();
        let store = self.open_store().map_err(core_error)?;
        let refresh_transcripts = request.refresh_transcripts;
        if refresh_transcripts {
            let sessions = store
                .list_sessions_for_scope(&daemon_scope_key(self)?)
                .map_err(core_error)?
                .sessions
                .into_iter()
                .filter(|session| agent.is_none_or(|expected| session.agent == expected))
                .collect::<Vec<_>>();
            let _ = self
                .state
                .session_runtime
                .analytics_tx
                .send(AnalyticsRefreshJob {
                    phase: "manual",
                    scope_key: daemon_scope_key(self)?,
                    sessions,
                });
        }
        let overview = store
            .overview_analytics_for_scope_until(
                &daemon_scope_key(self)?,
                agent,
                days,
                rank_days,
                end_date,
            )
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(overview).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn analytics_revision(&self) -> Result<runtime_schema::Revision, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let revision = store
            .analytics_revision_for_scope(&scope_key)
            .map_err(core_error)?;
        Ok(revision)
    }

    fn session_skill_index_status(
        &self,
    ) -> Result<runtime_schema::SessionSkillIndexStatus, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let status = store
            .session_skill_index_status_for_scope(
                &scope_key,
                self.state
                    .session_skill_index_running
                    .load(Ordering::Acquire),
            )
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(status).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn session_skill_index_run(
        &self,
        request: runtime_schema::SessionSkillIndexRunRequest,
    ) -> Result<runtime_schema::SessionSkillIndexStatus, DaemonError> {
        if self
            .state
            .session_skill_index_running
            .swap(true, Ordering::AcqRel)
        {
            return self.session_skill_index_status();
        }
        let force = request.force;
        let scope_key = daemon_scope_key(self)?;
        let result =
            tendi_core::session_skills::run_index_for_scope(&self.state.cwd, &scope_key, force)
                .map_err(core_error);
        self.state
            .session_skill_index_running
            .store(false, Ordering::Release);
        result?;
        self.session_skill_index_status()
    }

    fn session_skill_links(
        &self,
        request: runtime_schema::SessionSkillLinksRequest,
    ) -> Result<runtime_schema::SessionSkillLinkList, DaemonError> {
        let session_id = request.session_id;
        let agent = agent_kind_from_request(request.agent);
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        serde_json::from_value(
            serde_json::to_value(
                store
                    .session_skill_links_for_scope(&scope_key, &session_id, agent)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn skill_session_links(
        &self,
        request: runtime_schema::SkillSessionLinksRequest,
    ) -> Result<runtime_schema::SessionSkillLinkList, DaemonError> {
        let skill_id = request.skill_id;
        let scan = self.skill_projection_for_read_ids(std::slice::from_ref(&skill_id))?;
        let skill_paths = scan
            .skills
            .iter()
            .find(|skill| tendi_core::skills::skill_matches_id(skill, &skill_id))
            .map(|skill| {
                skill
                    .paths
                    .iter()
                    .map(|path| path.path.clone())
                    .collect::<Vec<_>>()
            })
            .ok_or_else(|| conflict_error(format!("unknown skill id: {skill_id}")))?;
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        serde_json::from_value(
            serde_json::to_value(
                store
                    .skill_session_links_for_scope(&scope_key, &skill_paths)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn settings_get(&self) -> Result<runtime_schema::AppSettings, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        serde_json::from_value(
            serde_json::to_value(store.app_settings().map_err(core_error)?)
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn settings_save(
        &self,
        request: runtime_schema::AppSettingsPatch,
    ) -> Result<runtime_schema::AppSettings, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let saved = store.patch_app_settings(request).map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(saved).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn session_projects_list(
        &self,
    ) -> Result<runtime_schema::SessionProjectSummaryList, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        serde_json::from_value(
            serde_json::to_value(
                store
                    .list_session_projects_for_scope(&scope_key)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn project_scan_scopes_list(
        &self,
    ) -> Result<runtime_schema::ProjectScanScopeList, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        serde_json::from_value(
            serde_json::to_value(store.project_scan_scopes().map_err(core_error)?)
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn project_scan_scopes_save(
        &self,
        request: runtime_schema::ProjectScanScopesSaveRequest,
    ) -> Result<runtime_schema::ProjectScanScopeList, DaemonError> {
        let paths = request.paths;
        let store = self.open_store().map_err(core_error)?;
        let saved = store
            .save_project_scan_scopes(paths.clone())
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(saved).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn projects_list(&self) -> Result<runtime_schema::ProjectRecordList, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        serde_json::from_value(
            serde_json::to_value(store.list_projects().map_err(core_error)?)
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn projects_scan(&self) -> Result<runtime_schema::ProjectsScanResponse, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let cwd = self.state.cwd.clone();
        let result = store
            .scan_projects_for_workspace(&cwd)
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn agent_configs_list(&self) -> Result<runtime_schema::AgentConfigFileList, DaemonError> {
        serde_json::from_value(
            serde_json::to_value(tendi_core::config::list_agent_configs().map_err(core_error)?)
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn agent_config_watch(
        &self,
        request: runtime_schema::AgentConfigWatchRequest,
    ) -> Result<runtime_schema::AgentConfigWatchResponse, DaemonError> {
        let path = PathBuf::from(request.path);
        tendi_core::config::read_agent_config(&path).map_err(core_error)?;
        self.register_config_watch_path(&path)?;
        Ok(runtime_schema::AgentConfigWatchResponse {
            path: path.to_string_lossy().into_owned(),
        })
    }

    fn agent_config_read(
        &self,
        request: runtime_schema::AgentConfigPathRequest,
    ) -> Result<runtime_schema::AgentConfigContent, DaemonError> {
        serde_json::from_value(
            serde_json::to_value(
                tendi_core::config::read_agent_config(Path::new(&request.path))
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn agent_config_save(
        &self,
        request: runtime_schema::AgentConfigSaveRequest,
    ) -> Result<runtime_schema::AgentConfigWriteResult, DaemonError> {
        let path = PathBuf::from(request.path);
        let watcher_handles_change = self.config_paths_are_watched(std::slice::from_ref(&path));
        let _resources =
            tendi_core::coordination::acquire_file_resources(std::slice::from_ref(&path))
                .map_err(core_error)?;
        match tendi_core::config::save_agent_config(
            &path,
            &request.expected_sha256,
            &request.content,
        ) {
            Ok(saved) => {
                if !watcher_handles_change {
                    self.invalidate_config_projections()?;
                }
                serde_json::from_value(serde_json::to_value(saved).map_err(internal_error)?)
                    .map_err(internal_error)
            }
            Err(error) => {
                if let Some(changed) =
                    error.downcast_ref::<tendi_core::config::ConfigChangedError>()
                {
                    return Err(DaemonError::with_data(
                        "CONFLICT",
                        changed.to_string(),
                        serde_json::to_value(&changed.current).map_err(internal_error)?,
                    ));
                }
                Err(core_error(error))
            }
        }
    }

    fn agent_configs_delete_many(
        &self,
        request: runtime_schema::AgentConfigsDeleteRequest,
    ) -> Result<runtime_schema::AgentConfigDeleteResult, DaemonError> {
        let paths = request
            .paths
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let watcher_handles_change = self.config_paths_are_watched(&paths);
        let configs = tendi_core::config::list_agent_configs().map_err(core_error)?;
        let _resources =
            tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
        tendi_core::config::delete_agent_configs(&paths).map_err(core_error)?;

        let store = self.open_store().map_err(core_error)?;
        let mut removed_profiles = Vec::new();
        for config in configs.iter().filter(|config| paths.contains(&config.path)) {
            let Some(profile) = config.profile.as_deref() else {
                continue;
            };
            let Some(key) = tendi_core::config_profile_key(config.agent) else {
                continue;
            };
            removed_profiles.push((key.to_string(), profile.to_string()));
        }
        let settings = store
            .clear_config_profiles_if_matching(&removed_profiles)
            .map_err(core_error)?;
        if !watcher_handles_change {
            self.invalidate_config_projections()?;
        }
        let remaining = configs
            .into_iter()
            .filter_map(|mut config| {
                if !paths.contains(&config.path) {
                    return Some(config);
                }
                if config.profile.is_some() {
                    return None;
                }
                config.exists = false;
                config.updated_at = None;
                Some(config)
            })
            .collect::<Vec<_>>();
        serde_json::from_value(json!({
            "configs": remaining,
            "deleted": paths,
            "configProfiles": settings.config_profiles,
        }))
        .map_err(internal_error)
    }

    fn config_profile_create(
        &self,
        request: runtime_schema::ConfigProfileCreateRequest,
    ) -> Result<runtime_schema::AgentConfigFile, DaemonError> {
        let agent = agent_kind_from_request(request.agent);
        serde_json::from_value(
            serde_json::to_value(
                tendi_core::config::create_config_profile(agent, &request.name, &request.content)
                    .map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn config_profile_set(
        &self,
        request: runtime_schema::ConfigProfileSetRequest,
    ) -> Result<runtime_schema::AppSettings, DaemonError> {
        let agent = agent_kind_from_request(request.agent);
        let profile = request.profile;
        let key = tendi_core::config_profile_key(agent)
            .ok_or_else(|| invalid_argument("config profiles are not supported for this agent"))?;
        let _resources = profile
            .as_deref()
            .map(|name| {
                let path = tendi_core::config::config_profile_path(agent, name)?;
                tendi_core::coordination::acquire_file_resources(&[path])
            })
            .transpose()
            .map_err(core_error)?;
        if let Some(name) = profile.as_deref() {
            tendi_core::config::validate_profile_name(name).map_err(core_error)?;
            if !tendi_core::config::config_profile_exists(agent, name).map_err(core_error)? {
                return Err(DaemonError::new(
                    "NOT_FOUND",
                    format!("config profile not found: {name}"),
                ));
            }
        }
        let store = self.open_store().map_err(core_error)?;
        let saved = store
            .set_config_profile(key, profile.as_deref())
            .map_err(core_error)?;
        self.invalidate_config_projections()?;
        serde_json::from_value(serde_json::to_value(saved).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn rules_list(&self) -> Result<runtime_schema::RuleRecordList, DaemonError> {
        let rules = tendi_core::rules::legacy_rule_records(&self.cached_rules()?);
        serde_json::from_value(serde_json::to_value(rules).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn rules_list_grouped(&self) -> Result<runtime_schema::GroupedRuleRecordList, DaemonError> {
        serde_json::from_value(serde_json::to_value(self.cached_rules()?).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn cached_rules(&self) -> Result<Vec<tendi_core::RuleRecord>, DaemonError> {
        let report = self.read_cached_projection::<tendi_core::rules::RuleScan>("rules")?;
        let rules = report.map(|report| report.rules).unwrap_or_default();
        self.configure_rule_watcher(&rules);
        Ok(rules)
    }

    fn rule_locations_get(
        &self,
        request: runtime_schema::RuleLocationsGetRequest,
    ) -> Result<runtime_schema::RuleLocationsGetResponse, DaemonError> {
        required_request_text(&request.resolved_path, "resolved_path")?;
        let scan = self.rules_projection()?;
        let rule = rule_by_resolved_path(&scan, Path::new(&request.resolved_path))?;
        let locations = tendi_core::rule_locations::global_rule_locations(&self.state.cwd, rule)
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(locations).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn rule_locations_update(
        &self,
        request: runtime_schema::RuleLocationsUpdateRequest,
    ) -> Result<runtime_schema::RuleLocationsUpdateResponse, DaemonError> {
        required_request_text(&request.resolved_path, "resolved_path")?;
        request_text_items(&request.add_paths, "add_paths")?;
        request_text_items(&request.remove_paths, "remove_paths")?;
        if request.add_paths.is_empty() && request.remove_paths.is_empty() {
            return Err(invalid_argument("no rule location changes"));
        }
        let original_path = PathBuf::from(request.resolved_path);
        let add_paths: Vec<_> = request.add_paths.into_iter().map(PathBuf::from).collect();
        let remove_paths: Vec<_> = request
            .remove_paths
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let scan = self.rules_projection()?;
        let rule = rule_by_resolved_path(&scan, &original_path)?;
        let next_path = tendi_core::rule_locations::update_global_rule_locations(
            &self.state.cwd,
            rule,
            &add_paths,
            &remove_paths,
        )
        .map_err(core_error)?;

        let resources: Vec<_> = add_paths
            .into_iter()
            .chain(remove_paths)
            .chain([original_path, next_path.clone()])
            .collect();
        let store = self.open_store().map_err(core_error)?;
        store
            .invalidate_projection_resources("rules", &self.state.cwd, &resources, true)
            .map_err(core_error)?;
        let updated = self.rules_projection()?;
        self.configure_rule_watcher(&updated.rules);
        self.emit_event(
            PROJECTION_CHANGED_EVENT,
            runtime_event(
                PROJECTION_CHANGED_EVENT,
                json!({ "domain": "rules", "error": Value::Null }),
            ),
        );
        let rule = rule_by_resolved_path(&updated, &next_path)?;
        serde_json::from_value(serde_json::to_value(rule).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn configure_rule_watcher(&self, rules: &[tendi_core::rules::RuleRecord]) {
        let files = rules
            .iter()
            .flat_map(|rule| {
                std::iter::once(&rule.resolved_path)
                    .chain(rule.sources.iter().map(|source| &source.path))
            })
            .filter_map(|path| {
                let parent = path.parent()?;
                let name = path.file_name()?;
                Some(
                    parent
                        .canonicalize()
                        .unwrap_or_else(|_| parent.to_path_buf())
                        .join(name),
                )
            })
            .collect::<BTreeSet<_>>();
        let directories = files
            .iter()
            .filter_map(|path| path.parent())
            .filter(|path| path.is_dir())
            .map(Path::to_path_buf)
            .collect::<BTreeSet<_>>();
        let Ok(mut state) = self.state.rule_runtime.watcher.lock() else {
            tendi_core::logging::global().warn("rule watcher state is unavailable", json!({}));
            return;
        };
        if state.watcher.is_none() {
            let tx = self.state.rule_runtime.watch_tx.clone();
            match notify::recommended_watcher(move |result: notify::Result<Event>| {
                let _ = tx.send(result);
            }) {
                Ok(watcher) => state.watcher = Some(watcher),
                Err(error) => {
                    tendi_core::logging::global().warn(
                        "rule watcher initialization failed",
                        json!({"error": error.to_string()}),
                    );
                    return;
                }
            }
        }

        let removed_directories = state
            .watched_dirs
            .difference(&directories)
            .cloned()
            .collect::<Vec<_>>();
        let added_directories = directories
            .difference(&state.watched_dirs)
            .cloned()
            .collect::<Vec<_>>();
        if !removed_directories.is_empty() || !added_directories.is_empty() {
            let mut paths = state
                .watcher
                .as_mut()
                .expect("rule watcher was initialized")
                .paths_mut();
            for directory in &removed_directories {
                let _ = paths.remove(directory);
            }
            let mut registered = Vec::new();
            for directory in added_directories {
                match paths.add(&directory, RecursiveMode::NonRecursive) {
                    Ok(()) => registered.push(directory),
                    Err(error) => tendi_core::logging::global().warn(
                        "rule watcher registration failed",
                        json!({"path": directory, "error": error.to_string()}),
                    ),
                }
            }
            if let Err(error) = paths.commit() {
                tendi_core::logging::global().warn(
                    "rule watcher registration failed",
                    json!({"error": error.to_string()}),
                );
                return;
            }
            state.watched_dirs.extend(registered);
            for directory in removed_directories {
                state.watched_dirs.remove(&directory);
            }
        }
        let watched_dirs = state.watched_dirs.clone();
        state.watched_files = files
            .into_iter()
            .filter(|path| {
                path.parent()
                    .is_some_and(|parent| watched_dirs.contains(parent))
            })
            .collect();
    }

    fn rule_paths_for_watch_event(&self, changed: &Path) -> Vec<PathBuf> {
        let Ok(state) = self.state.rule_runtime.watcher.lock() else {
            return Vec::new();
        };
        if state.watched_files.contains(changed) {
            return vec![changed.to_path_buf()];
        }
        if state.watched_dirs.contains(changed) {
            return state
                .watched_files
                .iter()
                .filter(|path| path.parent() == Some(changed))
                .cloned()
                .collect();
        }
        if changed
            .parent()
            .is_some_and(|parent| state.watched_dirs.contains(parent))
        {
            return vec![changed.to_path_buf()];
        }
        Vec::new()
    }

    fn rule_file_read(
        &self,
        request: runtime_schema::RuleFileReadRequest,
    ) -> Result<runtime_schema::RuleFileReadResponse, DaemonError> {
        required_request_text(&request.path, "path")?;
        let path = Path::new(&request.path);
        serde_json::from_value(
            serde_json::to_value(
                tendi_core::rules::read_rule_file_at_path(path).map_err(core_error)?,
            )
            .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn rule_file_save(
        &self,
        request: runtime_schema::RuleFileSaveRequest,
    ) -> Result<runtime_schema::RuleFileSaveResponse, DaemonError> {
        required_request_text(&request.path, "path")?;
        required_request_text(&request.expected_sha256, "expectedSha256")?;
        let path = request.path;
        let expected = request.expected_sha256;
        let content = request.content;
        let path = Path::new(&path);
        let before = self.rules_projection()?;
        let _resources = tendi_core::coordination::acquire_file_resources(&[path.to_path_buf()])
            .map_err(core_error)?;
        if !before.rules.iter().any(|rule| rule.matches_path(path)) {
            return Err(core_error(format!(
                "refusing to edit unknown rule {}",
                path.display()
            )));
        }
        let result = tendi_core::rules::save_rule_file_at_path(path, &expected, &content)
            .map_err(core_error)?;
        self.merge_projection(
            "rules",
            |mut current: tendi_core::rules::RuleScan| {
                if let Some(rule) = current
                    .rules
                    .iter_mut()
                    .find(|rule| rule.matches_path(path))
                {
                    rule.sha256 = result.sha256.clone();
                }
                Ok(current)
            },
            tendi_core::storage::Store::save_rules_for_workspace_if_revision,
        )?;
        serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn rule_file_delete_many(
        &self,
        request: runtime_schema::RuleFileDeleteManyRequest,
    ) -> Result<runtime_schema::RuleFileDeleteManyResponse, DaemonError> {
        required_request_texts(&request.paths, "paths")?;
        let paths = request
            .paths
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        let before = self.rules_projection()?;
        let _resources =
            tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
        for path in &paths {
            if !before.rules.iter().any(|rule| rule.has_source(path)) {
                return Err(core_error(format!(
                    "refusing to delete unknown rule {}",
                    path.display()
                )));
            }
        }
        tendi_core::rules::delete_rule_files(&paths).map_err(core_error)?;
        self.merge_projection(
            "rules",
            |mut current: tendi_core::rules::RuleScan| {
                current.rules.retain_mut(|rule| {
                    rule.sources.retain(|source| !paths.contains(&source.path));
                    !rule.sources.is_empty() && !paths.contains(&rule.resolved_path)
                });
                Ok(current)
            },
            tendi_core::storage::Store::save_rules_for_workspace_if_revision,
        )?;
        serde_json::from_value(json!({ "deleted": paths })).map_err(internal_error)
    }

    fn rules_projection(&self) -> Result<tendi_core::rules::RuleScan, DaemonError> {
        let cwd = self.state.cwd.clone();
        self.ensure_projection(
            "rules",
            |store| store.list_rules_for_workspace(&cwd),
            |store, revision| {
                let project_roots = Self::registered_project_roots(store)?;
                let report = tendi_core::rules::scan_rules_for_project_roots(&cwd, &project_roots)?;
                anyhow::ensure!(
                    store.save_rules_for_workspace_if_revision(&cwd, &report, revision)?,
                    "projection changed during preparation"
                );
                Ok(report)
            },
        )
    }

    fn hooks_list(&self) -> Result<runtime_schema::HookRecordList, DaemonError> {
        let report = self.read_cached_projection::<tendi_core::hooks::HookScan>("hooks")?;
        let hooks = report.map(|report| report.hooks).unwrap_or_default();
        serde_json::from_value(hook_records_runtime_value(&hooks)?).map_err(internal_error)
    }

    fn hook_delete(
        &self,
        request: runtime_schema::HookDeleteRequest,
    ) -> Result<runtime_schema::HookDeleteResponse, DaemonError> {
        required_request_text(&request.id, "id")?;
        let before = self.hooks_projection()?;
        let request = hook_delete_request_for_record(hook_for_id(&before.hooks, &request.id)?);
        let _resources = tendi_core::coordination::acquire_file_resources(&[request.path.clone()])
            .map_err(core_error)?;
        let deleted = tendi_core::hooks::hooks_matching_delete_requests(
            &before.hooks,
            std::slice::from_ref(&request),
        )
        .into_iter()
        .cloned()
        .collect::<Vec<_>>();
        tendi_core::hooks::delete_hook(request.clone()).map_err(core_error)?;
        let scan = tendi_core::hooks::refresh_hook_scan_after_delete(
            &self.state.cwd,
            before,
            std::slice::from_ref(&request),
        )
        .map_err(core_error)?;
        self.save_hook_scan(&scan, std::slice::from_ref(&request.path))?;
        serde_json::from_value(hook_mutation_delta_value(
            &scan,
            std::slice::from_ref(&request.path),
            deleted,
        )?)
        .map_err(internal_error)
    }

    fn hook_delete_many(
        &self,
        request: runtime_schema::HookDeleteManyRequest,
    ) -> Result<runtime_schema::HookDeleteManyResponse, DaemonError> {
        required_request_texts(&request.ids, "ids")?;
        let before = self.hooks_projection()?;
        let requests = request
            .ids
            .iter()
            .map(|id| {
                Ok(hook_delete_request_for_record(hook_for_id(
                    &before.hooks,
                    id,
                )?))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let deleted = tendi_core::hooks::hooks_matching_delete_requests(&before.hooks, &requests)
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        let resource_paths = requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>();
        let _resources = tendi_core::coordination::acquire_file_resources(&resource_paths)
            .map_err(core_error)?;
        tendi_core::hooks::delete_hooks(requests.clone()).map_err(core_error)?;
        let scan =
            tendi_core::hooks::refresh_hook_scan_after_delete(&self.state.cwd, before, &requests)
                .map_err(core_error)?;
        self.save_hook_scan(&scan, &resource_paths)?;
        let paths = requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>();
        serde_json::from_value(hook_mutation_delta_value(&scan, &paths, deleted)?)
            .map_err(internal_error)
    }

    fn hook_set_enabled(
        &self,
        request: runtime_schema::HookSetEnabledRequest,
    ) -> Result<runtime_schema::HookSetEnabledResponse, DaemonError> {
        required_request_text(&request.id, "id")?;
        let before = self.hooks_projection()?;
        let request = hook_set_enabled_request_for_record(
            hook_for_id(&before.hooks, &request.id)?,
            request.enabled,
        );
        let _resources = tendi_core::coordination::acquire_file_resources(&[request.path.clone()])
            .map_err(core_error)?;
        tendi_core::hooks::set_hooks_enabled(vec![request.clone()]).map_err(core_error)?;
        let scan = tendi_core::hooks::refresh_hook_scan_after_set_enabled(
            &self.state.cwd,
            before,
            &request,
        )
        .map_err(core_error)?;
        self.save_hook_scan(&scan, std::slice::from_ref(&request.path))?;
        serde_json::from_value(hook_mutation_delta_value(
            &scan,
            std::slice::from_ref(&request.path),
            Vec::new(),
        )?)
        .map_err(internal_error)
    }

    fn hook_set_enabled_many(
        &self,
        request: runtime_schema::HookSetEnabledManyRequest,
    ) -> Result<runtime_schema::HookSetEnabledManyResponse, DaemonError> {
        let before = self.hooks_projection()?;
        let requests = request
            .requests
            .into_iter()
            .map(|request| {
                required_request_text(&request.id, "id")?;
                Ok(hook_set_enabled_request_for_record(
                    hook_for_id(&before.hooks, &request.id)?,
                    request.enabled,
                ))
            })
            .collect::<Result<Vec<_>, DaemonError>>()?;
        if requests.is_empty() {
            return serde_json::from_value(json!({ "updated": [], "deleted": [] }))
                .map_err(internal_error);
        }
        let resource_paths = requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>();
        let _resources = tendi_core::coordination::acquire_file_resources(&resource_paths)
            .map_err(core_error)?;
        tendi_core::hooks::set_hooks_enabled(requests.clone()).map_err(core_error)?;
        let scan = tendi_core::hooks::refresh_hook_scan_after_set_enabled_many(
            &self.state.cwd,
            before,
            &requests,
        )
        .map_err(core_error)?;
        self.save_hook_scan(&scan, &resource_paths)?;
        let paths = requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>();
        serde_json::from_value(hook_mutation_delta_value(&scan, &paths, Vec::new())?)
            .map_err(internal_error)
    }

    fn hook_review(
        &self,
        request: runtime_schema::HookReviewRequest,
    ) -> Result<runtime_schema::HookReviewResponse, DaemonError> {
        required_request_text(&request.id, "id")?;
        let before = self.hooks_projection()?;
        let request = hook_review_request_for_record(hook_for_id(&before.hooks, &request.id)?);
        let path = request.path.clone();
        let _resources = tendi_core::coordination::acquire_file_resources(
            &tendi_core::hooks::hook_review_resource_paths(request.agent, &path)
                .map_err(core_error)?,
        )
        .map_err(core_error)?;
        let scan = tendi_core::hooks::review_hook_from_scan(before, request).map_err(core_error)?;
        self.save_hook_scan(&scan, std::slice::from_ref(&path))?;
        serde_json::from_value(hook_mutation_delta_value(
            &scan,
            std::slice::from_ref(&path),
            Vec::new(),
        )?)
        .map_err(internal_error)
    }

    fn hook_source_read(
        &self,
        request: runtime_schema::HookSourceReadRequest,
    ) -> Result<runtime_schema::HookSourceReadResponse, DaemonError> {
        let hook_match = tendi_core::hooks::HookSourceMatch {
            event: request.event,
            name: request.name,
            matcher: request.matcher,
            hook_type: request.hook_type,
            command: request.command,
            url: request.url,
            prompt: request.prompt,
            filter: request.filter,
            status_message: request.status_message,
            enabled: None,
        };
        let path = Path::new(&request.path);
        let result = tendi_core::hooks::read_hook_source_at_path(
            path,
            agent_kind_from_request(request.agent),
            Some(&request.expected_trust_hash),
            Some(&hook_match),
        )
        .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn mcp_list(&self) -> Result<runtime_schema::McpServerRecordList, DaemonError> {
        let report = self.read_cached_projection::<tendi_core::mcp::McpScan>("mcp")?;
        let servers = report.map(|report| report.servers).unwrap_or_default();
        serde_json::from_value(mcp_records_runtime_value(&servers)?).map_err(internal_error)
    }

    fn mcp_probe(
        &self,
        request: runtime_schema::McpProbeRequest,
    ) -> Result<runtime_schema::McpProbeResponse, DaemonError> {
        required_request_text(&request.id, "id")?;
        let report = self.mcp_projection()?;
        let current = mcp_server_for_id(&report.servers, &request.id)?.clone();
        let expected_trust_hash = current.trust_hash.clone();
        let expected_enabled = current.enabled;
        let internal_request = mcp_probe_request_for_record(&current);
        let updated =
            tendi_core::mcp::probe_server(internal_request, current).map_err(core_error)?;
        self.publish_mcp_probe(request, expected_trust_hash, expected_enabled, updated)
    }

    fn publish_mcp_probe(
        &self,
        request: runtime_schema::McpProbeRequest,
        expected_trust_hash: String,
        expected_enabled: bool,
        updated: tendi_core::mcp::McpServerRecord,
    ) -> Result<runtime_schema::McpProbeResponse, DaemonError> {
        let _resources = tendi_core::coordination::acquire_file_resources(&[updated.path.clone()])
            .map_err(core_error)?;
        tendi_core::mcp::verify_probe_source(&updated.path, &expected_trust_hash)
            .map_err(core_error)?;
        self.merge_projection("mcp", |mut report: tendi_core::mcp::McpScan| {
            let latest = mcp_server_for_id(&report.servers, &request.id)?;
            if latest.trust_hash != expected_trust_hash || latest.enabled != expected_enabled {
                return Err(conflict_error("MCP configuration changed while probing; probe the current configuration again"));
            }
            update_mcp_projection_for_probe(&mut report, &updated)?;
            Ok(report)
        }, tendi_core::storage::Store::save_mcp_for_workspace_if_revision)?;
        serde_json::from_value(json!({
            "updated": mcp_records_runtime_value(std::slice::from_ref(&updated))?
        }))
        .map_err(internal_error)
    }

    fn mcp_projection(&self) -> Result<tendi_core::mcp::McpScan, DaemonError> {
        let cwd = self.state.cwd.clone();
        self.ensure_projection(
            "mcp",
            |store| store.list_mcp_for_workspace(&cwd),
            |store, revision| Self::scan_mcp_metadata_projection(store, &cwd, revision),
        )
    }

    fn refresh_mcp_projection(&self) -> Result<(), DaemonError> {
        let cwd = self.state.cwd.clone();
        self.ensure_projection(
            "mcp",
            |store| Self::ready_mcp_projection(store, &cwd),
            |store, revision| Self::scan_mcp_projection(store, &cwd, revision),
        )
        .map(|_| ())
    }

    fn scan_mcp_projection(
        store: &tendi_core::storage::Store,
        cwd: &Path,
        revision: tendi_core::Revision,
    ) -> anyhow::Result<tendi_core::mcp::McpScan> {
        let project_roots = Self::registered_project_roots(store)?;
        let cached = store.read_cached_projection::<tendi_core::mcp::McpScan>("mcp", cwd)?;
        let report = tendi_core::mcp::scan_mcp_for_project_roots_with_cached(
            cwd,
            &project_roots,
            cached.as_ref(),
        )?;
        // Network probes are not repeated on a concurrent publication.
        if !store.save_mcp_for_workspace_if_revision(cwd, &report, revision)? {
            return store
                .read_cached_projection("mcp", cwd)?
                .ok_or_else(|| anyhow::anyhow!("MCP projection changed while probing"));
        }
        Ok(report)
    }

    fn scan_mcp_metadata_projection(
        store: &tendi_core::storage::Store,
        cwd: &Path,
        revision: tendi_core::Revision,
    ) -> anyhow::Result<tendi_core::mcp::McpScan> {
        let project_roots = Self::registered_project_roots(store)?;
        let report = tendi_core::mcp::scan_mcp_for_project_roots(cwd, &project_roots)?;
        anyhow::ensure!(
            store.save_mcp_for_workspace_if_revision(cwd, &report, revision)?,
            "projection changed during preparation"
        );
        Ok(report)
    }

    fn ready_mcp_projection(
        store: &tendi_core::storage::Store,
        cwd: &Path,
    ) -> anyhow::Result<Option<tendi_core::mcp::McpScan>> {
        if store.projection_status("mcp", cwd)? != tendi_core::storage::ProjectionStatus::Fresh {
            return Ok(None);
        }
        Ok(store.list_mcp_for_workspace(cwd)?)
    }

    fn mcp_set_enabled(
        &self,
        request: runtime_schema::McpSetEnabledRequest,
    ) -> Result<runtime_schema::McpSetEnabledResponse, DaemonError> {
        required_request_text(&request.id, "id")?;
        let mut report = self.mcp_projection()?;
        let current = mcp_server_for_id(&report.servers, &request.id)?.clone();
        let _resources = tendi_core::coordination::acquire_file_resources(&[current.path.clone()])
            .map_err(core_error)?;
        let internal_request = mcp_set_enabled_request_for_record(&current, request.enabled);
        let trust_hash =
            tendi_core::mcp::set_server_enabled(internal_request.clone()).map_err(core_error)?;
        report = self.merge_projection(
            "mcp",
            |mut current: tendi_core::mcp::McpScan| {
                update_mcp_projection_for_toggle(
                    &mut current,
                    &internal_request,
                    trust_hash.clone(),
                )?;
                Ok(current)
            },
            tendi_core::storage::Store::save_mcp_for_workspace_if_revision,
        )?;
        let updated = report
            .servers
            .iter()
            .find(|server| tendi_core::mcp::mcp_server_matches_id(server, &request.id))
            .cloned()
            .ok_or_else(|| {
                conflict_error(
                    "MCP server disappeared from the current projection while changing it",
                )
            })?;
        serde_json::from_value(json!({
            "updated": mcp_records_runtime_value(std::slice::from_ref(&updated))?
        }))
        .map_err(internal_error)
    }

    fn mcp_set_enabled_many(
        &self,
        request: runtime_schema::McpSetEnabledManyRequest,
    ) -> Result<runtime_schema::McpSetEnabledManyResponse, DaemonError> {
        if request.requests.is_empty() {
            return serde_json::from_value(json!({ "updated": [] })).map_err(internal_error);
        }
        let mut report = self.mcp_projection()?;
        let paths = request
            .requests
            .iter()
            .map(|request| {
                mcp_server_for_id(&report.servers, &request.id).map(|record| record.path.clone())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let _resources =
            tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
        let mut updated_ids = Vec::with_capacity(request.requests.len());
        let mut toggles = Vec::new();
        for request in request.requests {
            required_request_text(&request.id, "id")?;
            let current = mcp_server_for_id(&report.servers, &request.id)?.clone();
            let internal_request = mcp_set_enabled_request_for_record(&current, request.enabled);
            let trust_hash = tendi_core::mcp::set_server_enabled(internal_request.clone())
                .map_err(core_error)?;
            update_mcp_projection_for_toggle(&mut report, &internal_request, trust_hash.clone())?;
            toggles.push((internal_request, trust_hash));
            updated_ids.push(request.id);
        }
        report = self.merge_projection(
            "mcp",
            |mut current: tendi_core::mcp::McpScan| {
                for (request, trust_hash) in &toggles {
                    update_mcp_projection_for_toggle(&mut current, request, trust_hash.clone())?;
                }
                Ok(current)
            },
            tendi_core::storage::Store::save_mcp_for_workspace_if_revision,
        )?;
        let updated = report
            .servers
            .iter()
            .filter(|server| {
                updated_ids
                    .iter()
                    .any(|id| tendi_core::mcp::mcp_server_matches_id(server, id))
            })
            .cloned()
            .collect::<Vec<_>>();
        serde_json::from_value(json!({
            "updated": mcp_records_runtime_value(&updated)?
        }))
        .map_err(internal_error)
    }

    fn prompts_list(&self) -> Result<runtime_schema::PromptRecordList, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        serde_json::from_value(
            serde_json::to_value(store.list_prompts().map_err(core_error)?)
                .map_err(internal_error)?,
        )
        .map_err(internal_error)
    }

    fn prompt_save(
        &self,
        request: runtime_schema::PromptSaveRequest,
    ) -> Result<runtime_schema::PromptSaveResponse, DaemonError> {
        required_request_text(&request.title, "title")?;
        request_text_items(&request.tags, "tags")?;
        let id = optional_request_text(request.id);
        let title = request.title;
        let tags = request.tags;
        let body = request.body;
        let store = self.open_store().map_err(core_error)?;
        let prompt = tendi_core::storage::PromptWrite {
            id,
            title,
            tags,
            body,
        };
        let saved = store.save_prompt(prompt.clone()).map_err(core_error)?;
        let mut value = serde_json::to_value(saved).map_err(internal_error)?;
        if let Some(object) = value.as_object_mut() {
            object.remove("body");
        }
        serde_json::from_value(value).map_err(internal_error)
    }

    fn prompts_delete_many(
        &self,
        request: runtime_schema::PromptsDeleteManyRequest,
    ) -> Result<runtime_schema::PromptsDeleteManyResponse, DaemonError> {
        required_request_texts(&request.ids, "ids")?;
        let ids = request.ids;
        let store = self.open_store().map_err(core_error)?;
        let deleted = store.delete_prompts(&ids).map_err(core_error)?;
        serde_json::from_value(json!({ "deleted": deleted })).map_err(internal_error)
    }

    fn session_set_archived(
        &self,
        request: runtime_schema::SessionSetArchivedRequest,
    ) -> Result<runtime_schema::SessionRecord, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope_key = daemon_scope_key(self)?;
        let identity = session_identity_from_request(request.session);
        let session = store
            .list_sessions_for_scope(&scope_key)
            .map_err(core_error)?
            .sessions
            .into_iter()
            .find(|session| {
                session.id == identity.id
                    && session.agent == identity.agent
                    && session.path == identity.path
            })
            .ok_or_else(|| {
                invalid_argument("session source changed; refresh sessions and try again")
            })?;
        let target =
            tendi_core::set_session_archived(&session, request.archived).map_err(core_error)?;
        let paths = vec![session.path, target.clone()];
        let (upserts, deleted, analytics_sessions, base_revision, revision, operation_id) =
            process_session_watch_paths_once(self, &paths, &scope_key)?;
        if base_revision != revision {
            self.emit_revisioned_event(
                SESSION_SCAN_EVENT,
                &scope_key,
                "sessions",
                &operation_id,
                base_revision,
                revision,
                None,
                runtime_event(
                    SESSION_SCAN_EVENT,
                    json!({
                        "generation": self.state.session_runtime.generation.load(Ordering::SeqCst),
                        "phase": "watch", "upserts": upserts, "deleted": deleted,
                        "scanned": paths.len(), "complete": true, "error": Value::Null,
                    }),
                ),
            );
        }
        let _ = self
            .state
            .session_runtime
            .analytics_tx
            .send(AnalyticsRefreshJob {
                phase: "watch",
                scope_key: scope_key.clone(),
                sessions: analytics_sessions,
            });
        let updated = store
            .list_sessions_for_scope(&scope_key)
            .map_err(core_error)?
            .sessions
            .into_iter()
            .find(|session| {
                session.id == identity.id
                    && session.path == target
                    && session.agent == identity.agent
            })
            .ok_or_else(|| internal_error("archived session was not persisted"))?;
        Ok(session_record_runtime_value(updated))
    }

    fn session_release_held(
        &self,
        request: runtime_schema::SessionReleaseHeldRequest,
    ) -> Result<runtime_schema::SessionReleaseHeldResponse, DaemonError> {
        let identity = session_identity_from_request(request.session);
        let session = tendi_core::SessionRecord {
            id: identity.id,
            agent: identity.agent,
            title: None,
            project: None,
            repository: None,
            repository_url: None,
            logical_project_id: None,
            logical_project_name: None,
            path: identity.path,
            archived: None,
            archive_supported: false,
            resumable: true,
            started_at: None,
            updated_at: None,
            message_count: None,
            first_user_message: None,
            last_user_message: None,
            last_assistant_message: None,
            turn_count: None,
            model: None,
            mode: None,
            approval_mode: None,
            is_run_everything: None,
            parent_session_id: None,
            token_usage: None,
        };
        tendi_core::release_held_session(&session).map_err(core_error)?;
        session_ownership::refresh_now(self);
        Ok(None)
    }

    fn session_transcript(
        &self,
        request: runtime_schema::SessionTranscriptRequest,
    ) -> Result<runtime_schema::TranscriptPage, DaemonError> {
        let agent = agent_kind_from_request(request.agent);
        let page = tendi_core::transcript::parse_session_transcript_page_if_changed(
            Path::new(&request.path),
            agent,
            request.session_id.as_deref(),
            request.cursor.as_deref(),
            request.limit.map(|value| value as usize),
            request.known_source_version.as_deref(),
        )
        .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(page).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn session_transcript_locator(
        &self,
        request: runtime_schema::SessionTranscriptLocatorRequest,
    ) -> Result<runtime_schema::TranscriptLocatorPage, DaemonError> {
        let agent = agent_kind_from_request(request.agent);
        let page = tendi_core::transcript::parse_session_transcript_locator_page(
            Path::new(&request.path),
            agent,
            request.session_id.as_deref(),
        )
        .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(page).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn session_transcript_search(
        &self,
        request: runtime_schema::SessionTranscriptSearchRequest,
    ) -> Result<runtime_schema::TranscriptSearchResult, DaemonError> {
        let agent = agent_kind_from_request(request.agent);
        let scopes = tendi_core::transcript::TranscriptSearchScopes {
            user: request.scopes.user,
            assistant: request.scopes.assistant,
            system: request.scopes.system,
            tool: request.scopes.tool,
        };
        let result = tendi_core::transcript::search_session_transcript(
            Path::new(&request.path),
            agent,
            request.session_id.as_deref(),
            &request.query,
            &scopes,
        )
        .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn hooks_projection(&self) -> Result<tendi_core::hooks::HookScan, DaemonError> {
        let cwd = self.state.cwd.clone();
        self.ensure_projection(
            "hooks",
            |store| store.list_hooks_for_workspace(&cwd),
            |store, revision| {
                let roots = Self::registered_project_roots(store)?;
                let report = tendi_core::hooks::scan_hooks_for_project_roots(&cwd, &roots)?;
                anyhow::ensure!(
                    store.save_hooks_for_workspace_if_revision(&cwd, &report, revision)?,
                    "projection changed during preparation"
                );
                Ok(report)
            },
        )
    }

    fn save_hook_scan(
        &self,
        scan: &tendi_core::HookScan,
        paths: &[PathBuf],
    ) -> Result<(), DaemonError> {
        self.merge_projection(
            "hooks",
            |mut current: tendi_core::HookScan| {
                current.hooks.retain(|hook| !paths.contains(&hook.path));
                current.hooks.extend(
                    scan.hooks
                        .iter()
                        .filter(|hook| paths.contains(&hook.path))
                        .cloned(),
                );
                Ok(current)
            },
            tendi_core::storage::Store::save_hooks_for_workspace_if_revision,
        )
        .map(|_| ())
    }

    fn configure_session_watcher(
        &self,
        plan: &tendi_core::sessions::SessionWatchPlan,
    ) -> Result<(), DaemonError> {
        let tx = self.state.session_runtime.watch_tx.clone();
        let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
            let _ = tx.send(result);
        })
        .map_err(internal_error)?;
        let mut watched_paths = BTreeSet::new();
        {
            let mut paths = watcher.paths_mut();
            let mut error = None;
            for target in plan.targets.iter().filter(|target| target.path.exists()) {
                let mode = if target.recursive {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                match paths.add(&target.path, mode) {
                    Ok(()) => {
                        watched_paths.insert(target.path.clone());
                    }
                    Err(cause) => {
                        error = Some(internal_error(format!(
                            "failed to watch {}: {cause}",
                            target.path.display()
                        )));
                        break;
                    }
                }
            }
            paths.commit().map_err(internal_error)?;
            if let Some(error) = error {
                return Err(error);
            }
        }
        let mut watcher_state = self
            .state
            .session_runtime
            .watcher
            .lock()
            .map_err(|_| internal_error("session watcher is unavailable"))?;
        let watch_plan_changed = watcher_state
            .watch_plan
            .as_ref()
            .is_some_and(|configured_plan| configured_plan != plan);
        *watcher_state = SessionWatcherState {
            watcher: Some(watcher),
            watched_paths,
            dynamic_roots: plan.dynamic_roots.clone(),
            watch_plan: Some(plan.clone()),
        };
        drop(watcher_state);
        if watch_plan_changed {
            self.state
                .session_runtime
                .watch_revision
                .fetch_add(1, Ordering::AcqRel);
        }
        Ok(())
    }

    fn initialize_config_watcher(&self) {
        let Ok(configs) = tendi_core::config::list_agent_configs() else {
            return;
        };
        let mut directories = BTreeSet::new();
        for config in &configs {
            if let Some(directory) = existing_watch_directory(&config.path) {
                directories.insert(directory);
            } else {
                tendi_core::logging::global().warn(
                    "config watcher registration failed",
                    json!({ "path": config.path, "error": "config parent directory is unavailable" }),
                );
            }
        }
        if directories.is_empty() {
            return;
        }
        let Ok(mut state) = self.state.config_runtime.watcher.lock() else {
            tendi_core::logging::global().warn("config watcher is unavailable", json!({}));
            return;
        };
        if state.watcher.is_none() {
            let tx = self.state.config_runtime.watch_tx.clone();
            match notify::recommended_watcher(move |result: notify::Result<Event>| {
                let _ = tx.send(result);
            }) {
                Ok(watcher) => state.watcher = Some(watcher),
                Err(error) => {
                    tendi_core::logging::global().warn(
                        "config watcher registration failed",
                        json!({ "error": error.to_string() }),
                    );
                    return;
                }
            }
        }
        let new_directories = directories
            .difference(&state.watched_dirs)
            .cloned()
            .collect::<Vec<_>>();
        let mut registered = Vec::new();
        {
            let mut paths = state
                .watcher
                .as_mut()
                .expect("config watcher was initialized")
                .paths_mut();
            for directory in new_directories {
                match paths.add(&directory, RecursiveMode::NonRecursive) {
                    Ok(()) => registered.push(directory),
                    Err(error) => tendi_core::logging::global().warn(
                        "config watcher registration failed",
                        json!({ "path": directory, "error": error.to_string() }),
                    ),
                }
            }
            if let Err(error) = paths.commit() {
                tendi_core::logging::global().warn(
                    "config watcher registration failed",
                    json!({ "error": error.to_string() }),
                );
                return;
            }
        }
        state.watched_dirs.extend(registered);
        let watched_paths = configs
            .into_iter()
            .map(|config| config.path)
            .filter(|path| {
                existing_watch_directory(path)
                    .is_some_and(|directory| state.watched_dirs.contains(&directory))
            })
            .collect::<Vec<_>>();
        state.watched_paths.extend(watched_paths);
    }

    fn configure_skill_watcher(
        &self,
        scan: &tendi_core::skills::SkillScan,
    ) -> Result<(), DaemonError> {
        let mut paths = BTreeSet::new();
        paths.extend(
            scan.roots
                .iter()
                .filter(|root| root.path.is_dir())
                .map(|root| root.path.clone()),
        );
        paths.extend(scan.skills.iter().flat_map(|skill| {
            skill.paths.iter().filter_map(|path| {
                let directory = path
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| path.path.clone());
                directory.is_dir().then_some(directory)
            })
        }));
        if paths.is_empty() {
            return Ok(());
        }

        let mut state = self
            .state
            .skill_runtime
            .watcher
            .lock()
            .map_err(|_| internal_error("skill watcher is unavailable"))?;
        if state.watcher.is_none() {
            let tx = self.state.skill_runtime.watch_tx.clone();
            state.watcher = Some(
                notify::recommended_watcher(move |result: notify::Result<Event>| {
                    let _ = tx.send(result);
                })
                .map_err(internal_error)?,
            );
        }
        let new_paths = paths
            .difference(&state.watched_paths)
            .cloned()
            .collect::<Vec<_>>();
        if new_paths.is_empty() {
            return Ok(());
        }
        let mut registered = Vec::new();
        let mut error = None;
        {
            let mut watcher_paths = state
                .watcher
                .as_mut()
                .expect("skill watcher was initialized")
                .paths_mut();
            for path in new_paths {
                match watcher_paths.add(&path, RecursiveMode::Recursive) {
                    Ok(()) => registered.push(path),
                    Err(cause) => {
                        error = Some(internal_error(format!(
                            "failed to watch skill directory {}: {cause}",
                            path.display()
                        )));
                        break;
                    }
                }
            }
            watcher_paths.commit().map_err(internal_error)?;
        }
        state.watched_paths.extend(registered);
        if let Some(error) = error {
            return Err(error);
        }
        Ok(())
    }

    fn register_config_watch_path(&self, path: &Path) -> Result<(), DaemonError> {
        let Some(directory) = existing_watch_directory(path) else {
            return Err(internal_error(format!(
                "config parent directory is unavailable: {}",
                path.display()
            )));
        };
        let mut state = self
            .state
            .config_runtime
            .watcher
            .lock()
            .map_err(|_| internal_error("config watcher is unavailable"))?;
        if state.watcher.is_none() {
            let tx = self.state.config_runtime.watch_tx.clone();
            state.watcher = Some(
                notify::recommended_watcher(move |result: notify::Result<Event>| {
                    let _ = tx.send(result);
                })
                .map_err(internal_error)?,
            );
        }
        if !state.watched_dirs.contains(&directory) {
            state
                .watcher
                .as_mut()
                .expect("config watcher was initialized")
                .watch(&directory, RecursiveMode::NonRecursive)
                .map_err(|error| {
                    internal_error(format!(
                        "failed to watch config directory {}: {error}",
                        directory.display()
                    ))
                })?;
            state.watched_dirs.insert(directory.clone());
        }
        state.watched_paths.insert(path.to_path_buf());
        Ok(())
    }

    fn config_watch_paths(&self) -> Vec<PathBuf> {
        self.state
            .config_runtime
            .watcher
            .lock()
            .map(|state| state.watched_paths.iter().cloned().collect())
            .unwrap_or_default()
    }

    fn config_paths_are_watched(&self, paths: &[PathBuf]) -> bool {
        self.state.background_enabled
            && !paths.is_empty()
            && self
                .state
                .config_runtime
                .watcher
                .lock()
                .map(|state| paths.iter().all(|path| state.watched_paths.contains(path)))
                .unwrap_or(false)
    }

    fn skills_list(&self) -> Result<runtime_schema::SkillRecordList, DaemonError> {
        // An existing snapshot can populate read-only UI immediately while a
        // stale projection is refreshed in the background.
        let scan = match self.read_cached_projection::<tendi_core::skills::SkillScan>("skills")? {
            Some(scan) => scan,
            None => {
                let scan = self.refresh_pending_skills()?;
                self.schedule_skill_reconciliation();
                scan
            }
        };
        if let Err(error) = self.configure_skill_watcher(&scan) {
            tendi_core::logging::global().warn(
                "skill watcher registration failed",
                json!({ "error": error.message }),
            );
        }
        let skills = scan.skills;
        serde_json::from_value(skills_runtime_value(&skills)?).map_err(internal_error)
    }

    fn skills_refresh(&self) -> Result<runtime_schema::SkillsRefreshResponse, DaemonError> {
        let scan = { self.scan_and_persist()? };
        let check_revision = self.skill_projection_revision()?;
        let update_check = self.start_skill_update_check(scan.clone(), check_revision);
        serde_json::from_value(json!({ "skills": scan.skills, "updateCheck": update_check }))
            .map_err(internal_error)
    }

    fn reconcile_skill_visibility_after_external_change(
        &self,
        paths: &[PathBuf],
    ) -> Result<(), DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let _projection = tendi_core::coordination::ResourceLease::acquire(
            store.path(),
            &tendi_core::coordination::shared_projection_key("skills"),
        )
        .map_err(core_error)?;
        store
            .invalidate_projection_resources("skills", &self.state.cwd, paths, true)
            .map_err(core_error)?;
        self.clear_skill_reconciliation_backoff(&self.state.cwd);
        self.schedule_skill_reconciliation();
        Ok(())
    }

    fn skills_targets(&self) -> Result<runtime_schema::SkillTargetRecordList, DaemonError> {
        let targets = std::iter::once(("shared", "Shared", true))
            .chain(
                tendi_core::skill_targets::listed_targets()
                    .map(|target| (target.id, target.display_name, target.supports_global())),
            )
            .map(|(id, display_name, supports_global)| {
                let target = id.parse::<tendi_core::SkillTarget>().map_err(core_error)?;
                let global_path = if supports_global {
                    Some(
                        tendi_core::skill_targets::skill_target_root(
                            &self.state.cwd,
                            &target,
                            tendi_core::SkillInstallScope::Global,
                        )
                        .map_err(core_error)?
                        .to_string_lossy()
                        .into_owned(),
                    )
                } else {
                    None
                };
                Ok(runtime_schema::SkillTargetRecord {
                    id: id.to_string(),
                    display_name: display_name.to_string(),
                    supports_global,
                    global_path,
                })
            })
            .collect::<Result<Vec<_>, DaemonError>>()?;
        Ok(targets)
    }

    fn skills_backup_status(
        &self,
    ) -> Result<runtime_schema::SkillsBackupStatusResponse, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let config = store.skill_backup_config().map_err(core_error)?;
        let catalog = tendi_core::skill_backup::backup_catalog(&store, &self.state.cwd)
            .map_err(core_error)?;
        if store
            .projection_status("skills", &self.state.cwd)
            .map_err(core_error)?
            != tendi_core::storage::ProjectionStatus::Fresh
        {
            self.schedule_projection_refresh("skills");
        }
        if config.is_none() {
            return serde_json::from_value(json!({
                "config": config,
                "statuses": [],
                "versions": [],
                "catalog": catalog,
            }))
            .map_err(internal_error);
        }
        let cached_scan = store
            .list_skills_cached_for_workspace(&self.state.cwd)
            .map_err(core_error)?;
        let paths = cached_scan
            .as_ref()
            .map(|scan| {
                scan.skills
                    .iter()
                    .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut statuses =
            tendi_core::skill_backup::backup_statuses_for_paths(&store, &self.state.cwd, &paths)
                .map_err(core_error)?;
        let excluded_paths = cached_scan
            .as_ref()
            .map(|scan| {
                scan.skills
                    .iter()
                    .flat_map(|skill| {
                        let reason = if skill.is_system {
                            Some("system-skill")
                        } else {
                            tendi_core::skills::skill_backup_exclusion_reason(&skill.paths)
                        };
                        skill.paths.iter().filter_map(move |path| {
                            reason.map(|reason| (path.path.clone(), reason))
                        })
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        for status in &mut statuses {
            if let Some(reason) = excluded_paths.get(&status.skill_path) {
                status.state = "excluded".to_string();
                status.reason = Some((*reason).to_string());
            }
        }
        let versions = if config.is_some() {
            tendi_core::skill_backup::backup_versions(&store, 50).map_err(core_error)?
        } else {
            Vec::new()
        };
        serde_json::from_value(json!({
            "config": config,
            "statuses": statuses,
            "versions": versions,
            "catalog": catalog,
        }))
        .map_err(internal_error)
    }

    fn skills_backup_configure(
        &self,
        request: runtime_schema::SkillsBackupConfigureRequest,
    ) -> Result<runtime_schema::SkillsBackupConfigureResponse, DaemonError> {
        required_request_text(&request.repository, "repository")?;
        let repository = request.repository;
        let repository_path = Path::new(&repository);
        let is_remote = !repository_path.exists()
            && tendi_core::skill_backup::is_remote_repository(&repository);
        let (remote_url, checkout_path) = if is_remote {
            let checkout_path = request
                .checkout_path
                .filter(|path| !path.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or(tendi_core::skill_backup::default_checkout_path().map_err(core_error)?);
            (repository, checkout_path)
        } else {
            let requested_path = PathBuf::from(&repository);
            let checkout_path =
                tendi_core::skill_backup::discover_git_repository_root(&requested_path)
                    .map_err(core_error)?
                    .unwrap_or(requested_path);
            (String::new(), checkout_path)
        };
        let contents = request
            .contents
            .map(backup_contents_from_request)
            .unwrap_or_default();
        let mut config = tendi_core::skill_backup::BackupConfig::new(remote_url, checkout_path);
        config.contents = contents;
        config.validate().map_err(core_error)?;
        let working_directory = config
            .checkout_path
            .parent()
            .unwrap_or_else(|| Path::new("."));
        if !config.remote_url.is_empty() {
            tendi_core::skill_backup::validate_remote(&config.remote_url, working_directory)
                .map_err(core_error)?;
        }
        tendi_core::skill_backup::sync_checkout_for_restore(&config).map_err(core_error)?;
        let store = self.open_store().map_err(core_error)?;
        let config = store
            .save_skill_backup_config(&config)
            .map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(config).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn skills_backup_now(&self) -> Result<runtime_schema::SkillsBackupNowResponse, DaemonError> {
        if self.state.backup_sync_running.swap(true, Ordering::AcqRel) {
            return Err(invalid_argument("a skill sync is already running"));
        }
        let report = (|| -> Result<_, DaemonError> {
            self.refresh_backup_projections()?;
            let store = self.open_store().map_err(core_error)?;
            tendi_core::skill_backup::backup_now(&store, &self.state.cwd).map_err(core_error)
        })();
        self.state
            .backup_sync_running
            .store(false, Ordering::Release);
        let report = report?;
        serde_json::from_value(serde_json::to_value(report).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn skills_backup_sync(&self) -> Result<runtime_schema::SkillsBackupSyncResponse, DaemonError> {
        // Legacy clients may request a background snapshot. Publication now
        // requires the explicit Sync action; a receiving device never pushes.
        serde_json::from_value(json!({ "scheduled": false })).map_err(internal_error)
    }

    fn skills_backup_versions(
        &self,
        request: runtime_schema::SkillsBackupVersionsRequest,
    ) -> Result<runtime_schema::SkillsBackupVersionsResponse, DaemonError> {
        let limit = request.limit.unwrap_or(50) as usize;
        let store = self.open_store().map_err(core_error)?;
        let versions =
            tendi_core::skill_backup::backup_versions(&store, limit).map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(versions).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn skills_backup_pull(
        &self,
        request: runtime_schema::SkillsBackupPullRequest,
    ) -> Result<runtime_schema::SkillsBackupPullResponse, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let plan = self.prepare_backup_pull(&store, &request)?;
        self.finish_backup_pull(request, plan)
    }

    fn prepare_backup_pull(
        &self,
        store: &tendi_core::storage::Store,
        request: &runtime_schema::SkillsBackupPullRequest,
    ) -> Result<tendi_core::skill_backup::BackupPullPlan, DaemonError> {
        required_request_text(&request.target, "target")?;
        required_request_text(&request.scope, "scope")?;
        let target = request
            .target
            .parse::<tendi_core::SkillTarget>()
            .map_err(core_error)?;
        let scope = request
            .scope
            .parse::<tendi_core::SkillInstallScope>()
            .map_err(core_error)?;
        tendi_core::skill_backup::plan_backup_pull(
            store,
            &self.state.cwd,
            &target,
            scope,
            request.revision.as_deref(),
        )
        .map_err(core_error)
    }

    fn finish_backup_pull(
        &self,
        request: runtime_schema::SkillsBackupPullRequest,
        plan: tendi_core::skill_backup::BackupPullPlan,
    ) -> Result<runtime_schema::SkillsBackupPullResponse, DaemonError> {
        if request.dry_run.unwrap_or(false) {
            return serde_json::from_value(serde_json::to_value(plan).map_err(internal_error)?)
                .map_err(internal_error);
        }
        if !request.confirmed.unwrap_or(false) {
            return Err(invalid_argument(
                "pull requires confirmed: true after preview",
            ));
        }
        let resolutions = request
            .resolutions
            .unwrap_or_default()
            .into_iter()
            .map(
                |resolution| tendi_core::skill_backup::BackupRestoreResolution {
                    id: resolution.id,
                    action: resolution.action,
                },
            )
            .collect::<Vec<_>>();
        let before = self.skill_projection_for_mutation()?;
        let store = self.open_store().map_err(core_error)?;
        let operations = tendi_core::skill_backup::apply_backup_pull(
            &plan,
            &store,
            &self.state.cwd,
            &resolutions,
        )
        .map_err(core_error)?;
        let paths = operations
            .iter()
            .map(|operation| operation.target.clone())
            .collect::<Vec<_>>();
        self.invalidate_skill_projection(&paths)?;
        self.invalidate_config_projections()?;
        let rule_paths = operations
            .iter()
            .filter(|operation| operation.category == "rules")
            .map(|operation| operation.target.clone())
            .collect::<Vec<_>>();
        if !rule_paths.is_empty() {
            store
                .invalidate_projection_resources("rules", &self.state.cwd, &rule_paths, true)
                .map_err(core_error)?;
            self.schedule_projection_refresh("rules");
        }
        let scan = self.refresh_skill_projection(before, &[], &paths)?;
        serde_json::from_value(json!({ "revision": plan.revision, "targetRoot": plan.target_root, "operations": operations, "updated": scan.skills })).map_err(internal_error)
    }

    fn skills_backup_restore(
        &self,
        request: runtime_schema::SkillsBackupRestoreRequest,
    ) -> Result<runtime_schema::SkillsBackupRestoreResponse, DaemonError> {
        required_request_text(&request.revision, "revision")?;
        required_request_text(&request.target, "target")?;
        required_request_text(&request.scope, "scope")?;
        if let Some(skill_ids) = request.skill_ids.as_ref() {
            required_request_texts(skill_ids, "skillIds")?;
        }
        let revision = request.revision;
        let skill_ids = request.skill_ids.unwrap_or_default();
        let target = request
            .target
            .parse::<tendi_core::SkillTarget>()
            .map_err(core_error)?;
        let scope = request
            .scope
            .parse::<tendi_core::SkillInstallScope>()
            .map_err(core_error)?;
        let store = self.open_store().map_err(core_error)?;
        let plan = tendi_core::skill_backup::plan_backup_restore(
            &store,
            &self.state.cwd,
            &revision,
            &skill_ids,
            &target,
            scope,
        )
        .map_err(core_error)?;
        if request.dry_run.unwrap_or(false) {
            return serde_json::from_value(serde_json::to_value(plan).map_err(internal_error)?)
                .map_err(internal_error);
        }
        if !request.confirmed.unwrap_or(false) {
            return Err(invalid_argument(
                "sync restore requires confirmed: true after preview",
            ));
        }
        let resolutions = request
            .resolutions
            .unwrap_or_default()
            .into_iter()
            .map(
                |resolution| tendi_core::skill_backup::BackupRestoreResolution {
                    id: resolution.id,
                    action: resolution.action,
                },
            )
            .collect::<Vec<_>>();
        let before = self.skill_projection_for_mutation()?;
        let resources = tendi_core::coordination::acquire_file_resources(
            &tendi_core::skill_backup::backup_restore_resource_paths(&plan),
        )
        .map_err(core_error)?;
        let applied =
            tendi_core::skill_backup::apply_backup_restore_without_database(&plan, &resolutions)
                .map_err(core_error)?;
        let operations = applied.operations;
        store
            .upsert_skill_source_records_for_workspace(&self.state.cwd, &applied.source_records)
            .map_err(core_error)?;
        self.invalidate_skill_projection(
            &applied
                .source_records
                .iter()
                .map(|record| record.skill_path.clone())
                .collect::<Vec<_>>(),
        )?;
        drop(resources);
        let refresh_ids = Vec::new();
        let extra_skill_dirs = operations
            .iter()
            .filter(|operation| operation.status == "restored")
            .map(|operation| operation.target.clone())
            .collect::<Vec<_>>();
        let scan = self.refresh_skill_projection(before, &refresh_ids, &extra_skill_dirs)?;
        let updated = skills_matching_paths(&scan.skills, &extra_skill_dirs);
        serde_json::from_value(json!({ "operations": operations, "updated": updated }))
            .map_err(internal_error)
    }

    fn skills_backup_adopt(
        &self,
        request: runtime_schema::SkillsBackupAdoptRequest,
    ) -> Result<runtime_schema::SkillsBackupAdoptResponse, DaemonError> {
        required_request_text(&request.name, "name")?;
        required_request_text(&request.skill_path, "skillPath")?;
        let name = request.name;
        let skill_path = PathBuf::from(request.skill_path);
        self.skills_backup_adopt_records(vec![(name, skill_path)])
    }

    fn skills_backup_adopt_many(
        &self,
        request: runtime_schema::SkillsBackupAdoptManyRequest,
    ) -> Result<runtime_schema::SkillsBackupAdoptManyResponse, DaemonError> {
        if request.skills.is_empty() {
            return Err(invalid_argument("skills must not be empty"));
        }
        for entry in &request.skills {
            required_request_text(&entry.name, "skills[].name")?;
            required_request_text(&entry.skill_path, "skills[].skillPath")?;
        }
        let records = request
            .skills
            .into_iter()
            .map(|entry| (entry.name, PathBuf::from(entry.skill_path)))
            .collect::<Vec<_>>();
        self.skills_backup_adopt_records(records)
    }

    fn skills_backup_adopt_records(
        &self,
        entries: Vec<(String, PathBuf)>,
    ) -> Result<runtime_schema::BackupAdoptResponse, DaemonError> {
        let before = self.skill_projection_for_mutation()?;
        let paths = entries
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>();
        let resources =
            tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
        let store = self.open_store().map_err(core_error)?;
        let mut records = Vec::with_capacity(entries.len());
        for (name, skill_path) in &entries {
            records.push(
                tendi_core::skill_backup::skill_backup_record_for_adoption(
                    skill_path,
                    name.clone(),
                )
                .map_err(core_error)?,
            );
        }
        store
            .upsert_skill_source_records_for_workspace(&self.state.cwd, &records)
            .map_err(core_error)?;
        self.invalidate_skill_projection(&paths)?;
        drop(resources);
        let refresh_ids = Vec::new();
        let refresh_dirs = records
            .iter()
            .map(|record| record.skill_path.clone())
            .collect::<Vec<_>>();
        let scan = self.refresh_skill_projection(before, &refresh_ids, &refresh_dirs)?;
        let updated = skills_matching_paths(&scan.skills, &refresh_dirs);
        serde_json::from_value(json!({
            "records": records,
            "updated": updated,
            "skills": updated,
        }))
        .map_err(internal_error)
    }

    fn skills_backup_disconnect(
        &self,
    ) -> Result<runtime_schema::SkillsBackupDisconnectResponse, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let disconnected = store.clear_skill_backup_config().map_err(core_error)?;
        serde_json::from_value(json!({ "disconnected": disconnected })).map_err(internal_error)
    }

    fn skills_create(
        &self,
        request: runtime_schema::SkillsCreateRequest,
    ) -> Result<runtime_schema::SkillsCreateResponse, DaemonError> {
        let target = request
            .target
            .parse::<tendi_core::SkillTarget>()
            .map_err(core_error)?;
        let before = self.skill_projection_for_mutation()?;
        let directory = tendi_core::skills::create_local_skill(
            &self.state.cwd,
            &target,
            &request.name,
            &request.description,
        )
        .map_err(core_error)?;
        let directories = vec![directory];
        let refreshed = self.refresh_skill_projection(before, &[], &directories)?;
        serde_json::from_value(json!({
            "updated": skills_matching_paths(&refreshed.skills, &directories),
        }))
        .map_err(internal_error)
    }

    fn skills_add(
        &self,
        request: runtime_schema::SkillsAddRequest,
    ) -> Result<runtime_schema::SkillsAddResponse, DaemonError> {
        let bundled_source = request.source.trim() == tendi_core::bundled_skill::INSTALL_SOURCE;
        let options = self.skill_add_options(&request)?;
        if bundled_source {
            tendi_core::bundled_skill::install_source_path().map_err(core_error)?;
        }
        if request.dry_run {
            let plan = tendi_core::skills::plan_skill_add(&self.state.cwd, &options)
                .map_err(core_error)?;
            let source_fingerprint =
                tendi_core::skills::skill_add_catalog_fingerprint(&plan).map_err(core_error)?;
            let id = self.next_preview_id("add")?;
            self.state
                .add_preview
                .lock()
                .map_err(|_| internal_error("skill add preview store is unavailable"))?
                .insert(
                    id.clone(),
                    SkillAddPreview {
                        options,
                        plan: plan.clone(),
                        source_fingerprint,
                    },
                )
                .map_err(conflict_error)?;
            return serde_json::from_value(json!({
                "applied": false,
                "plan": plan,
                "previewId": id,
            }))
            .map_err(internal_error);
        }

        let preview_id = request
            .preview_id
            .ok_or_else(|| invalid_argument("missing or empty argument: previewId"))?;
        let preview = {
            let mut stored = self
                .state
                .add_preview
                .lock()
                .map_err(|_| internal_error("skill add preview store is unavailable"))?;
            let preview = stored.get(&preview_id).ok_or_else(|| {
                conflict_error("skill add preview expired; preview the installation again")
            })?;
            if preview.options.source != options.source
                || preview.options.target != options.target
                || preview.options.scope != options.scope
                || preview.options.skills != options.skills
                || preview.options.copy != options.copy
                || preview.options.overwrite != options.overwrite
                || preview.options.visibility != options.visibility
            {
                return Err(conflict_error(
                    "skill add options changed; preview the installation again",
                ));
            }
            stored
                .remove(&preview_id)
                .expect("checked skill add preview")
        };
        let before = self.skill_projection_for_mutation()?;
        let resources = tendi_core::coordination::acquire_file_resources(
            &tendi_core::skills::skill_add_resource_paths_for_workspace(
                &preview.plan,
                &self.state.cwd,
            )
            .map_err(core_error)?,
        )
        .map_err(core_error)?;
        if tendi_core::skills::skill_add_catalog_fingerprint(&preview.plan).map_err(core_error)?
            != preview.source_fingerprint
        {
            return Err(conflict_error(
                "skill add source changed; preview the installation again",
            ));
        }
        let report = tendi_core::skills::apply_skill_add_preview(&preview.plan, &options)
            .map_err(core_error)?;
        let store = self.open_store().map_err(core_error)?;
        let visibility_values = report
            .results
            .iter()
            .map(|result| {
                (
                    result
                        .target
                        .canonicalize()
                        .unwrap_or_else(|_| result.target.clone()),
                    options.visibility,
                )
            })
            .collect::<Vec<_>>();
        store
            .upsert_skill_visibilities_for_workspace(&self.state.cwd, &visibility_values)
            .map_err(core_error)?;
        let source_records =
            tendi_core::skills::skill_source_records_for_add(&report).map_err(core_error)?;
        let snapshots =
            tendi_core::skills::capture_skill_snapshots(&source_records).map_err(core_error)?;
        store
            .persist_skill_update_persistence_for_workspace(
                &self.state.cwd,
                &source_records,
                &snapshots,
            )
            .map_err(core_error)?;
        if let Err(error) = tendi_core::skill_lock::record_install(&report, &self.state.cwd) {
            tendi_core::logging::global().warn(
                "failed to update Skills CLI lock file after skill installation",
                json!({ "error": error.to_string() }),
            );
        }
        let refresh_ids = Vec::new();
        let extra_skill_dirs = report
            .results
            .iter()
            .map(|result| result.target.clone())
            .collect::<Vec<_>>();
        self.invalidate_skill_projection(
            &report
                .results
                .iter()
                .map(|result| result.target.clone())
                .collect::<Vec<_>>(),
        )?;
        drop(resources);
        let refreshed = self.refresh_skill_projection(before, &refresh_ids, &extra_skill_dirs)?;
        let updated = skills_matching_paths(&refreshed.skills, &extra_skill_dirs);
        if bundled_source {
            tendi_core::bundled_skill::dismiss_prompt().map_err(core_error)?;
        }
        serde_json::from_value(json!({
            "applied": true,
            "report": report,
            "plan": report.plan,
            "results": report.results,
            "updated": updated,
        }))
        .map_err(internal_error)
    }

    fn skills_add_preview_read(
        &self,
        request: runtime_schema::SkillsAddPreviewReadRequest,
    ) -> Result<runtime_schema::SkillsAddPreviewReadResponse, DaemonError> {
        required_request_text(&request.preview_id, "previewId")?;
        required_request_text(&request.skill_name, "skillName")?;
        let preview_id = request.preview_id;
        let skill_name = request.skill_name;
        let preview = self
            .state
            .add_preview
            .lock()
            .map_err(|_| internal_error("skill add preview store is unavailable"))?;
        let skill = preview
            .get(&preview_id)
            .and_then(|preview| {
                preview
                    .plan
                    .available
                    .iter()
                    .find(|skill| skill.name == skill_name)
            })
            .ok_or_else(|| conflict_error("skill is not in the current preview"))?;
        let path = skill.path.join("SKILL.md");
        let name = skill.name.clone();
        drop(preview);
        let content =
            fs::read_to_string(&path).map_err(|error| core_error(anyhow::Error::new(error)))?;
        serde_json::from_value(json!({
            "name": name,
            "relativePath": "SKILL.md",
            "content": content,
        }))
        .map_err(internal_error)
    }

    fn skills_distribute(
        &self,
        request: runtime_schema::SkillsDistributeRequest,
    ) -> Result<runtime_schema::SkillsDistributeResponse, DaemonError> {
        required_request_texts(&request.source_paths, "sourcePaths")?;
        let targets = distribution_targets(&request)?;
        let dry_run = request.dry_run.unwrap_or(false);
        let preview_id = request.preview_id;
        let sources = request
            .source_paths
            .into_iter()
            .map(PathBuf::from)
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return Err(invalid_argument("sourcePaths must not be empty"));
        }
        required_request_text(&request.scope, "scope")?;
        required_request_text(&request.mode, "mode")?;
        let scope = request
            .scope
            .parse::<tendi_core::SkillInstallScope>()
            .map_err(core_error)?;
        let mode = request
            .mode
            .parse::<tendi_core::skills::SkillDistributionMode>()
            .map_err(core_error)?;

        if targets.len() > 1 {
            if dry_run || preview_id.is_some() {
                return Err(invalid_argument(
                    "multi-target skill distribution does not support dryRun or previewId",
                ));
            }
            return serde_json::from_value(
                self.skills_distribute_to_targets(&sources, &targets, scope, mode)?,
            )
            .map_err(internal_error);
        }

        let target = targets
            .into_iter()
            .next()
            .ok_or_else(|| invalid_argument("target or targets must not be empty"))?;

        if dry_run {
            let scan = self.skill_projection_for_preview(&sources)?;
            let plans = sources
                .iter()
                .map(|source| {
                    tendi_core::skills::plan_skill_distribution_for_scan(
                        &self.state.cwd,
                        &scan,
                        source,
                        &target,
                        scope,
                        mode,
                    )
                    .map_err(core_error)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let id = self.next_preview_id("distribution")?;
            self.state
                .distribution_preview
                .lock()
                .map_err(|_| internal_error("skill distribution preview store is unavailable"))?
                .insert(
                    id.clone(),
                    SkillDistributionPreview {
                        sources,
                        target,
                        scope,
                        plans: plans.clone(),
                    },
                )
                .map_err(conflict_error)?;
            return serde_json::from_value(json!({
                "applied": false,
                "plans": plans,
                "previewId": id,
            }))
            .map_err(internal_error);
        }

        let mut before = None;
        let plans = if let Some(preview_id) = preview_id.as_deref() {
            let mut stored =
                self.state.distribution_preview.lock().map_err(|_| {
                    internal_error("skill distribution preview store is unavailable")
                })?;
            let preview = stored.get(preview_id).ok_or_else(|| {
                conflict_error("skill distribution preview expired; preview the change again")
            })?;
            if preview.sources != sources || preview.target != target || preview.scope != scope {
                return Err(conflict_error(
                    "skill distribution options changed; preview the change again",
                ));
            }
            stored
                .remove(preview_id)
                .expect("checked skill distribution preview")
                .plans
        } else {
            let scan = self.skill_projection_for_preview(&sources)?;
            before = Some(scan.clone());
            let plans = sources
                .iter()
                .map(|source| {
                    tendi_core::skills::plan_skill_distribution_for_scan(
                        &self.state.cwd,
                        &scan,
                        source,
                        &target,
                        scope,
                        mode,
                    )
                    .map_err(core_error)
                })
                .collect::<Result<Vec<_>, _>>()?;
            plans
        };

        serde_json::from_value(self.apply_skill_distribution_plans(plans, mode, before)?)
            .map_err(internal_error)
    }

    fn skills_distribute_to_targets(
        &self,
        sources: &[PathBuf],
        targets: &[tendi_core::SkillTarget],
        scope: tendi_core::SkillInstallScope,
        mode: tendi_core::skills::SkillDistributionMode,
    ) -> Result<Value, DaemonError> {
        let scan = self.skill_projection_for_preview(sources)?;
        let mut plans = Vec::new();
        for target in targets {
            for source in sources {
                plans.push(
                    tendi_core::skills::plan_skill_distribution_for_scan(
                        &self.state.cwd,
                        &scan,
                        source,
                        target,
                        scope,
                        mode,
                    )
                    .map_err(core_error)?,
                );
            }
        }
        if mode == tendi_core::skills::SkillDistributionMode::Move {
            let mut canonical_by_source = BTreeMap::<PathBuf, PathBuf>::new();
            for plan in &mut plans {
                let original_source = plan.source.clone();
                if let Some(canonical_source) = canonical_by_source.get(&original_source) {
                    plan.source = canonical_source.clone();
                    plan.source_symlink = false;
                    plan.mode = tendi_core::skills::SkillDistributionMode::Symlink;
                } else {
                    let canonical_source = if plan.status == "ready" {
                        plan.destination.clone()
                    } else {
                        plan.source.clone()
                    };
                    canonical_by_source.insert(original_source, canonical_source);
                }
            }
        }
        self.apply_skill_distribution_plans_without_mode_override(plans, Some(scan))
    }

    fn apply_skill_distribution_plans(
        &self,
        mut plans: Vec<tendi_core::skills::SkillDistributionPlan>,
        mode: tendi_core::skills::SkillDistributionMode,
        before: Option<tendi_core::skills::SkillScan>,
    ) -> Result<Value, DaemonError> {
        for plan in &mut plans {
            plan.mode = mode;
        }
        self.apply_skill_distribution_plans_locked(plans, before)
    }

    fn apply_skill_distribution_plans_without_mode_override(
        &self,
        plans: Vec<tendi_core::skills::SkillDistributionPlan>,
        before: Option<tendi_core::skills::SkillScan>,
    ) -> Result<Value, DaemonError> {
        self.apply_skill_distribution_plans_locked(plans, before)
    }

    fn apply_skill_distribution_plans_locked(
        &self,
        plans: Vec<tendi_core::skills::SkillDistributionPlan>,
        before: Option<tendi_core::skills::SkillScan>,
    ) -> Result<Value, DaemonError> {
        let paths = plans
            .iter()
            .flat_map(tendi_core::skills::skill_distribution_resource_paths)
            .collect::<Vec<_>>();
        let resources =
            tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
        let results = plans
            .iter()
            .map(tendi_core::skills::apply_skill_distribution_plan)
            .collect::<Result<Vec<_>, _>>()
            .map_err(core_error)?;
        let store = self.open_store().map_err(core_error)?;
        for plan in &plans {
            store
                .copy_skill_visibility_for_workspace(
                    &self.state.cwd,
                    &plan.source,
                    &plan.destination,
                    plan.mode == tendi_core::skills::SkillDistributionMode::Move,
                )
                .map_err(core_error)?;
        }
        let mut target_records = Vec::with_capacity(plans.len());
        let mut moved_sources = Vec::new();
        for plan in &plans {
            let mut target_record = plan.source_record.clone();
            target_record.skill_path = plan.destination.clone();
            target_record.origin = "tendi-distribution".to_string();
            if plan.mode == tendi_core::skills::SkillDistributionMode::Move {
                moved_sources.push(plan.source_record.skill_path.clone());
            }
            target_records.push(target_record);
        }
        moved_sources.sort();
        moved_sources.dedup();
        let snapshots =
            tendi_core::skills::capture_skill_snapshots(&target_records).map_err(core_error)?;
        store
            .persist_skill_update_persistence_for_workspace_with_deleted(
                &self.state.cwd,
                &moved_sources,
                &target_records,
                &snapshots,
            )
            .map_err(core_error)?;
        self.invalidate_skill_projection(&paths)?;
        drop(resources);
        let before = match before {
            Some(scan) => scan,
            None => self.skill_projection_for_mutation()?,
        };
        let refresh_ids = plans
            .iter()
            .filter_map(|plan| {
                before
                    .skills
                    .iter()
                    .find(|skill| {
                        skill
                            .paths
                            .iter()
                            .any(|path| path.path == plan.source_record.skill_path)
                    })
                    .map(|skill| skill.id.clone())
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let extra_skill_dirs = plans
            .iter()
            .map(|plan| plan.destination.clone())
            .collect::<Vec<_>>();
        let refreshed = self.refresh_skill_projection(before, &refresh_ids, &extra_skill_dirs)?;
        let updated =
            skills_matching_ids_or_paths(&refreshed.skills, &refresh_ids, &extra_skill_dirs);
        Ok(json!({
            "applied": true,
            "plans": plans,
            "results": results,
            "updated": updated,
        }))
    }

    fn skills_remove_locations(
        &self,
        request: runtime_schema::SkillsRemoveLocationsRequest,
    ) -> Result<runtime_schema::SkillsRemoveLocationsResponse, DaemonError> {
        let ids = request.skill_ids;
        let target_ids = request.targets;
        request_text_items(&ids, "skillIds")?;
        request_text_items(&target_ids, "targets")?;
        if ids.is_empty() {
            return Err(invalid_argument("skillIds must not be empty"));
        }
        if target_ids.is_empty() {
            return Err(invalid_argument("targets must not be empty"));
        }
        let scope = request
            .scope
            .parse::<tendi_core::SkillInstallScope>()
            .map_err(core_error)?;
        let target_roots = target_ids
            .iter()
            .map(|target| {
                let parsed = target
                    .parse::<tendi_core::SkillTarget>()
                    .map_err(core_error)?;
                let root =
                    tendi_core::skill_targets::skill_target_root(&self.state.cwd, &parsed, scope)
                        .map_err(core_error)?;
                Ok::<_, DaemonError>(root)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let store = self.open_store().map_err(core_error)?;
        let scan = self.skill_projection_for_ids(&ids)?;
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for skill in scan.skills.iter().filter(|skill| {
            ids.iter()
                .any(|id| tendi_core::skills::skill_matches_id(skill, id))
        }) {
            if skill.is_system {
                return Err(conflict_error(format!(
                    "refusing to remove a location from read-only system skill {}",
                    skill.name
                )));
            }
            for path in &skill.paths {
                let is_target_path = path
                    .path
                    .parent()
                    .is_some_and(|parent| target_roots.iter().any(|root| root == parent));
                if !is_target_path || !seen.insert(path.path.clone()) {
                    continue;
                }
                let metadata = fs::symlink_metadata(&path.path)
                    .map_err(|error| core_error(anyhow::Error::new(error)))?;
                let kind = if metadata.file_type().is_symlink() {
                    "symlink"
                } else if metadata.is_dir() {
                    "directory"
                } else if metadata.is_file() {
                    "file"
                } else {
                    return Err(conflict_error(format!(
                        "refusing to remove unsupported path {}",
                        path.path.display()
                    )));
                };
                targets.push(tendi_core::skills::SkillDeleteTarget {
                    name: skill.name.clone(),
                    path: path.path.clone(),
                    kind: kind.to_string(),
                });
            }
        }

        let plan = tendi_core::skills::SkillDeletePlan {
            targets,
            dependencies: Vec::new(),
            dependents: Vec::new(),
        };
        let requested_paths = plan
            .targets
            .iter()
            .map(|target| target.path.clone())
            .collect::<Vec<_>>();
        // Rehoming changes both canonical installations and their projections.
        let mut resources_paths = tendi_core::skills::skill_delete_resource_paths(&plan);
        resources_paths.extend(
            scan.skills
                .iter()
                .filter(|skill| {
                    ids.iter()
                        .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                })
                .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone())),
        );
        let resources = tendi_core::coordination::acquire_file_resources(&resources_paths)
            .map_err(core_error)?;
        let mut dirty_paths = resources_paths.clone();
        dirty_paths.extend(
            resources_paths
                .iter()
                .filter_map(|path| path.canonicalize().ok()),
        );
        let requested_path_set = requested_paths.iter().cloned().collect::<BTreeSet<_>>();
        let mut rehomed_paths = BTreeSet::new();
        for skill in scan.skills.iter().filter(|skill| {
            ids.iter()
                .any(|id| tendi_core::skills::skill_matches_id(skill, id))
        }) {
            let canonical_targets = plan
                .targets
                .iter()
                .filter(|target| target.kind == "directory")
                .filter(|target| skill.paths.iter().any(|path| path.path == target.path))
                .filter_map(|target| {
                    let canonical = target.path.canonicalize().ok()?;
                    let projections = skill
                        .paths
                        .iter()
                        .filter(|candidate| {
                            candidate.path != target.path
                                && !requested_path_set.contains(&candidate.path)
                                && fs::symlink_metadata(&candidate.path)
                                    .map(|metadata| metadata.file_type().is_symlink())
                                    .unwrap_or(false)
                                && candidate.path.canonicalize().ok().as_ref() == Some(&canonical)
                        })
                        .map(|candidate| candidate.path.clone())
                        .collect::<Vec<_>>();
                    projections
                        .first()
                        .cloned()
                        .map(|destination| (target.path.clone(), destination, projections))
                })
                .collect::<Vec<_>>();
            for (source, destination, projections) in canonical_targets {
                tendi_core::skills::rehome_canonical_skill_and_relink_projections(
                    &source,
                    &destination,
                    &projections,
                )
                .map_err(core_error)?;
                store
                    .copy_skill_visibility_for_workspace(
                        &self.state.cwd,
                        &source,
                        &destination,
                        true,
                    )
                    .map_err(core_error)?;
                rehomed_paths.insert(source);
            }
        }
        let plan = tendi_core::skills::SkillDeletePlan {
            targets: plan
                .targets
                .into_iter()
                .filter(|target| !rehomed_paths.contains(&target.path))
                .collect(),
            dependencies: plan.dependencies,
            dependents: plan.dependents,
        };
        let summary = tendi_core::skills::format_delete_plan(&plan);
        let deleted_visibility_paths = plan
            .targets
            .iter()
            .filter(|target| target.kind == "directory")
            .map(|target| {
                target
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| target.path.clone())
            })
            .collect::<Vec<_>>();
        tendi_core::skills::apply_skill_delete_plan(&plan).map_err(core_error)?;
        let paths = requested_paths;
        let cwd = self.state.cwd.clone();
        store
            .delete_skill_sources_for_workspace(&cwd, &paths, &deleted_visibility_paths)
            .map_err(core_error)?;
        self.invalidate_skill_projection(&dirty_paths)?;
        drop(resources);
        let scan = self.refresh_skill_projection(scan, &ids, &[])?;
        let updated = skills_matching_ids(&scan.skills, &ids);
        let deleted = ids
            .iter()
            .filter(|id| {
                !scan
                    .skills
                    .iter()
                    .any(|skill| tendi_core::skills::skill_matches_id(skill, id))
            })
            .cloned()
            .collect::<Vec<_>>();
        serde_json::from_value(json!({
            "summary": summary,
            "applied": true,
            "plan": plan,
            "updated": updated,
            "deleted": deleted,
        }))
        .map_err(internal_error)
    }

    fn skills_set(
        &self,
        request: runtime_schema::SkillsSetRequest,
    ) -> Result<runtime_schema::SkillsSetResponse, DaemonError> {
        let visibility = skill_visibility_from_request(request.visibility);
        let dry_run = request.dry_run.unwrap_or(false);
        let scan = self.skill_projection()?;
        let ids = if let Some(pattern) = request.pattern.as_deref() {
            tendi_core::skills::skill_ids_matching_pattern(&scan, pattern)
        } else {
            request.skill_ids.unwrap_or_default()
        };
        request_text_items(&ids, "skillIds")?;
        if ids.is_empty() {
            return Err(invalid_argument("no skills matched the selection"));
        }
        let before = self.skill_projection_for_ids(&ids)?;
        let changeset =
            tendi_core::skills::plan_visibility_many_for_scan(&before, &ids, visibility)
                .map_err(core_error)?;
        let summary = tendi_core::skills::format_changeset(&changeset);
        if !dry_run {
            let store = self.open_store().map_err(core_error)?;
            let mut paths = tendi_core::skills::changeset_resource_paths(&changeset);
            paths.extend(
                before
                    .skills
                    .iter()
                    .filter(|skill| {
                        ids.iter()
                            .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                    })
                    .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone())),
            );
            let resources =
                tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
            let previous = store
                .skill_visibilities_for_workspace(&self.state.cwd)
                .map_err(core_error)?;
            let selected_paths = before
                .skills
                .iter()
                .filter(|skill| {
                    ids.iter()
                        .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                })
                .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone()))
                .collect::<Vec<_>>();
            let materialization =
                match tendi_core::skills::SkillWriteTransaction::prepare(&selected_paths) {
                    Ok(materialization) => materialization,
                    Err(error) => return Err(core_error(error)),
                };
            let visibility_values = before
                .skills
                .iter()
                .filter(|skill| {
                    ids.iter()
                        .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                })
                .flat_map(|skill| skill.paths.iter())
                .map(|path| {
                    (
                        path.path
                            .canonicalize()
                            .unwrap_or_else(|_| path.path.clone()),
                        visibility,
                    )
                })
                .collect::<Vec<_>>();
            let result = (|| -> anyhow::Result<_> {
                store
                    .upsert_skill_visibilities_for_workspace(&self.state.cwd, &visibility_values)?;
                if let Err(error) = tendi_core::skills::apply_changes(&changeset) {
                    let inserted = visibility_values
                        .iter()
                        .map(|(path, _)| path.clone())
                        .collect::<Vec<_>>();
                    store.delete_skill_visibilities_for_workspace(&self.state.cwd, &inserted)?;
                    let previous_values = previous
                        .iter()
                        .filter(|(path, _)| inserted.contains(path))
                        .map(|(path, value)| (path.clone(), *value))
                        .collect::<Vec<_>>();
                    store.upsert_skill_visibilities_for_workspace(
                        &self.state.cwd,
                        &previous_values,
                    )?;
                    return Err(error);
                }
                Ok(())
            })();
            if let Err(error) = result {
                let rollback = materialization.rollback();
                return match rollback {
                    Ok(()) => Err(core_error(error)),
                    Err(rollback_error) => Err(core_error(format!(
                        "{error:#}; skill materialization rollback failed: {rollback_error:#}"
                    ))),
                };
            }
            materialization.commit();
            self.invalidate_skill_projection(&paths)?;
            drop(resources);
            let refreshed = self.refresh_skill_projection(before, &ids, &[])?;
            let updated = skills_matching_ids_or_paths(&refreshed.skills, &ids, &selected_paths);
            return serde_json::from_value(json!({
                "summary": summary,
                "applied": true,
                "updated": updated,
            }))
            .map_err(internal_error);
        }
        serde_json::from_value(json!({
            "summary": summary,
            "applied": false,
            "updated": Value::Null,
        }))
        .map_err(internal_error)
    }

    fn skills_wrap(
        &self,
        request: runtime_schema::SkillsWrapRequest,
    ) -> Result<runtime_schema::SkillsWrapResponse, DaemonError> {
        required_request_text(&request.name, "name")?;
        let name = request.name;
        let description = request.description;
        let manual_children = request.manual_children.unwrap_or(false);
        let refresh = request.refresh.unwrap_or(false);
        let dry_run = request.dry_run.unwrap_or(false);
        let scan = self.skill_projection()?;
        let ids = if let Some(pattern) = request.pattern.as_deref() {
            tendi_core::skills::skill_ids_matching_pattern(&scan, pattern)
        } else {
            request.skill_ids.unwrap_or_default()
        };
        request_text_items(&ids, "skillIds")?;
        if ids.is_empty() {
            return Err(invalid_argument("no skills matched the selection"));
        }
        let mut before = self.skill_projection_for_ids(&ids)?;
        let shared_target = "shared"
            .parse::<tendi_core::SkillTarget>()
            .map_err(core_error)?;
        let shared_root = tendi_core::skill_targets::skill_target_root(
            &self.state.cwd,
            &shared_target,
            tendi_core::SkillInstallScope::Global,
        )
        .map_err(core_error)?;
        if !before.roots.iter().any(|root| root.path == shared_root) {
            before.roots.push(tendi_core::skills::SkillRoot {
                path: shared_root,
                scope: "global".to_string(),
                agent: tendi_core::AgentKind::Shared,
                plugin_id: None,
                plugin_enabled: None,
            });
        }
        let changeset = if refresh {
            tendi_core::skills::refresh_wrapper_for_ids(&before, &name, &ids, manual_children)
        } else {
            tendi_core::skills::plan_wrapper_for_ids(
                &before,
                &name,
                &ids,
                description.as_deref(),
                manual_children,
            )
        }
        .map_err(core_error)?;
        let summary = tendi_core::skills::format_changeset(&changeset);
        if !dry_run {
            let mut paths = tendi_core::skills::changeset_resource_paths(&changeset);
            paths.extend(
                before
                    .skills
                    .iter()
                    .filter(|skill| {
                        ids.iter()
                            .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                    })
                    .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone())),
            );
            let resources =
                tendi_core::coordination::acquire_file_resources(&paths).map_err(core_error)?;
            let selected_paths = if manual_children {
                before
                    .skills
                    .iter()
                    .filter(|skill| {
                        skill.name != name
                            && ids
                                .iter()
                                .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                    })
                    .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone()))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let materialization =
                tendi_core::skills::SkillWriteTransaction::prepare(&selected_paths)
                    .map_err(core_error)?;
            let result = (|| -> anyhow::Result<_> {
                tendi_core::skills::apply_changes(&changeset)?;
                if manual_children {
                    let store = self.open_store()?;
                    let values = before
                        .skills
                        .iter()
                        .filter(|skill| {
                            skill.name != name
                                && ids
                                    .iter()
                                    .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                        })
                        .flat_map(|skill| skill.paths.iter())
                        .map(|path| {
                            (
                                path.path
                                    .canonicalize()
                                    .unwrap_or_else(|_| path.path.clone()),
                                tendi_core::SkillVisibility::Manual,
                            )
                        })
                        .collect::<Vec<_>>();
                    store.upsert_skill_visibilities_for_workspace(&self.state.cwd, &values)?;
                }
                Ok(())
            })();
            if let Err(error) = result {
                let rollback = materialization.rollback();
                return match rollback {
                    Ok(()) => Err(core_error(error)),
                    Err(rollback_error) => Err(core_error(format!(
                        "{error:#}; skill materialization rollback failed: {rollback_error:#}"
                    ))),
                };
            }
            materialization.commit();
            self.invalidate_skill_projection(&paths)?;
            drop(resources);
            let refresh_ids = ids;
            let extra_skill_dirs = changeset
                .changes
                .iter()
                .filter_map(|change| change.path.parent().map(Path::to_path_buf))
                .collect::<Vec<_>>();
            let refreshed =
                self.refresh_skill_projection(before, &refresh_ids, &extra_skill_dirs)?;
            let updated =
                skills_matching_ids_or_paths(&refreshed.skills, &refresh_ids, &extra_skill_dirs);
            return serde_json::from_value(json!({
                "summary": summary,
                "applied": true,
                "updated": updated,
            }))
            .map_err(internal_error);
        }
        serde_json::from_value(json!({
            "summary": summary,
            "applied": false,
            "updated": Value::Null,
        }))
        .map_err(internal_error)
    }

    fn skills_updates(
        &self,
        request: runtime_schema::SkillsUpdatesRequest,
    ) -> Result<runtime_schema::SkillsUpdatesResponse, DaemonError> {
        if request.check.unwrap_or(false) {
            let (scan, check_revision) = self.cached_skill_projection_with_revision()?;
            return serde_json::from_value(json!({
                "updateCheck": self.start_skill_update_check(scan, check_revision),
            }))
            .map_err(internal_error);
        }
        let scan = self.scan_and_persist()?;
        serde_json::from_value(serde_json::to_value(scan.skills).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn skills_updates_cancel(
        &self,
    ) -> Result<runtime_schema::SkillsUpdatesCancelResponse, DaemonError> {
        let running = self.state.skill_update.cancel();
        serde_json::from_value(json!({
            "status": if running { "cancellation-requested" } else { "not-running" },
        }))
        .map_err(internal_error)
    }

    fn start_skill_update_check(
        &self,
        scan: tendi_core::skills::SkillScan,
        check_revision: tendi_core::Revision,
    ) -> &'static str {
        let skill_ids = scan
            .skills
            .iter()
            .map(|skill| skill.id.clone())
            .collect::<Vec<_>>();
        if let Ok(Some(updates)) = self.cached_skill_update_reports_at_revision(
            &scan,
            &skill_ids,
            check_revision,
            SkillUpdateCacheUse::Check,
        ) {
            tendi_core::logging::global().info(
                "skill update check completed from cache",
                json!({
                    "skillCount": scan.skills.len(),
                    "cacheTtlMs": SKILL_UPDATE_REPORT_CACHE_TTL.as_secs_f64() * 1000.0,
                }),
            );
            self.emit_event(
                SKILL_UPDATE_EVENT,
                runtime_event(
                    SKILL_UPDATE_EVENT,
                    json!({
                        "status": "completed",
                        "skills": scan.skills,
                        "updates": updates,
                        "error": Value::Null,
                    }),
                ),
            );
            return "started";
        }
        let Some(job) = self.state.skill_update.start() else {
            return "already-running";
        };
        if self
            .state
            .skill_update_check
            .lock()
            .map(|mut cache| *cache = None)
            .is_err()
        {
            return "unavailable";
        }
        let daemon = self.clone();
        let operation_id = match tendi_core::OperationId::new(format!(
            "skill-update-check-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        )) {
            Ok(operation_id) => operation_id,
            Err(_) => {
                return "unavailable";
            }
        };
        let token = job.token();
        let step = request_scheduler::Step::acquire(
            request_scheduler::Workload::Prepare,
            Vec::new(),
            move || {
                let ids = scan
                    .skills
                    .iter()
                    .map(|skill| skill.id.clone())
                    .collect::<Vec<_>>();
                let paths =
                    tendi_core::skills::skill_update_preparation_resource_paths(&scan, &ids)?;
                let resources = vec![tendi_core::coordination::ResourceRequest::files(paths)?];
                Ok(request_scheduler::Step::acquire(
                    request_scheduler::Workload::ExternalIo,
                    resources,
                    move || {
                        let result = (|| -> Result<Value, DaemonError> {
                            let updates =
                                tendi_core::skills::check_skill_updates_for_scan_with_cancel(
                                    &scan,
                                    job.cancelled(),
                                );
                            if job.cancelled().load(Ordering::Acquire) {
                                return Err(DaemonError::new(
                                    "CANCELLED",
                                    "skill update check cancelled",
                                ));
                            }
                            daemon.cache_skill_update_check(check_revision, &scan, &updates)?;
                            Ok(json!({
                                "status": "completed",
                                "skills": scan.skills,
                                "updates": updates,
                                "error": Value::Null,
                            }))
                        })();
                        let event = match result {
                            Ok(value) => value,
                            Err(error) => json!({
                                "status": "failed",
                                "skills": Value::Null,
                                "updates": [],
                                "error": error.message,
                            }),
                        };
                        drop(job);
                        daemon.emit_event(
                            SKILL_UPDATE_EVENT,
                            runtime_event(SKILL_UPDATE_EVENT, event),
                        );
                        Ok(request_scheduler::Step::Complete(()))
                    },
                ))
            },
        );
        let rejected_daemon = self.clone();
        if self
            .state
            .requests
            .submit_with_rejection(operation_id, step, token, move |error| {
                rejected_daemon.emit_event(
                    SKILL_UPDATE_EVENT,
                    runtime_event(
                        SKILL_UPDATE_EVENT,
                        json!({
                            "status": "failed",
                            "skills": Value::Null,
                            "updates": [],
                            "error": error.to_string(),
                        }),
                    ),
                );
            })
            .is_err()
        {
            return "unavailable";
        }
        "started"
    }

    fn skills_update(
        &self,
        request: runtime_schema::SkillsUpdateRequest,
    ) -> Result<runtime_schema::SkillsUpdateResponse, DaemonError> {
        let scan = self.skill_projection()?;
        let ids = if let Some(pattern) = request.pattern.as_deref() {
            tendi_core::skills::skill_ids_matching_pattern(&scan, pattern)
        } else {
            request.skill_ids.clone().unwrap_or_default()
        };
        request_text_items(&ids, "skillIds")?;
        if ids.is_empty() {
            return Err(invalid_argument("no skills matched the selection"));
        }
        let plan_started = Instant::now();
        let store = self.open_store().map_err(core_error)?;
        let (plan, used_cached_reports) =
            self.plan_skill_updates_for_selection(&scan, &ids, &store)?;
        tendi_core::logging::global().info(
            "skill update planning completed",
            json!({
                "skillCount": ids.len(),
                "usedCachedReports": used_cached_reports,
                "dryRun": request.dry_run.unwrap_or(false),
                "fileChangeCount": plan.file_changes.changes.len(),
                "durationMs": plan_started.elapsed().as_secs_f64() * 1000.0,
            }),
        );
        self.finish_skill_update(request, scan, plan)
    }

    fn finish_skill_update(
        &self,
        request: runtime_schema::SkillsUpdateRequest,
        scan: tendi_core::skills::SkillScan,
        plan: tendi_core::skills::SkillUpdatePlan,
    ) -> Result<runtime_schema::SkillsUpdateResponse, DaemonError> {
        let dry_run = request.dry_run.unwrap_or(false);
        let summary = tendi_core::skills::format_update_plan(&plan);
        let can_apply = plan.can_apply();
        if !dry_run && !can_apply {
            return Err(conflict_error(
                "skill update has no applicable changes; preview the update again",
            ));
        }
        if !dry_run {
            let store = self.open_store().map_err(core_error)?;
            let resolutions = request
                .resolutions
                .as_ref()
                .map(|resolutions| resolutions.extra.clone())
                .unwrap_or_default();
            let prepared =
                tendi_core::skills::prepare_skill_update_plan_with_resolutions(&plan, &resolutions)
                    .map_err(core_error)?;
            tendi_core::skills::apply_prepared_skill_update_plan_for_workspace(
                &store,
                &self.state.cwd,
                &prepared,
            )
            .map_err(core_error)?;
            let refresh_ids = skill_update_refresh_ids(&scan, &plan);
            let extra_skill_dirs = skill_update_refresh_dirs(&plan);
            let scan = self.refresh_skill_projection(scan, &refresh_ids, &extra_skill_dirs)?;
            let updated =
                skills_matching_ids_or_paths(&scan.skills, &refresh_ids, &extra_skill_dirs);
            return serde_json::from_value(json!({
                "summary": summary,
                "applied": true,
                "canApply": can_apply,
                "plan": plan,
                "updated": updated
            }))
            .map_err(internal_error);
        }
        serde_json::from_value(json!({
            "summary": summary,
            "applied": false,
            "canApply": can_apply,
            "plan": plan,
            "updated": Value::Null
        }))
        .map_err(internal_error)
    }

    fn skills_update_many(
        &self,
        request: runtime_schema::SkillsUpdateManyRequest,
    ) -> Result<runtime_schema::SkillsUpdateManyResponse, DaemonError> {
        let ids = request.skill_ids;
        required_request_texts(&ids, "skillIds")?;
        let dry_run = request.dry_run.unwrap_or(false);
        let plan_started = Instant::now();
        tendi_core::logging::global().info(
            "skill update many planning started",
            json!({ "skillCount": ids.len(), "dryRun": dry_run }),
        );
        let preview_id = if dry_run {
            None
        } else {
            Some(request.preview_id.ok_or_else(|| {
                conflict_error("skill update preview expired; preview the update again")
            })?)
        };
        let plan = if dry_run {
            let scan = self.skill_projection_for_ids(&ids)?;
            let store = self.open_store().map_err(core_error)?;
            let (plan, used_cached_reports) =
                self.plan_skill_updates_for_selection(&scan, &ids, &store)?;
            tendi_core::logging::global().info(
                "skill update many planning completed",
                json!({
                    "skillCount": ids.len(),
                    "dryRun": dry_run,
                    "usedCachedReports": used_cached_reports,
                    "durationMs": plan_started.elapsed().as_secs_f64() * 1000.0,
                    "canApply": plan.can_apply(),
                    "fileChangeCount": plan.file_changes.changes.len(),
                    "gitUpdateCount": plan.git_updates.len(),
                    "mergeIssueCount": plan.merge_issues.len(),
                }),
            );
            plan
        } else {
            let preview_id = preview_id.as_deref().expect("non-dry-run has preview id");
            let mut stored = self
                .state
                .update_preview
                .lock()
                .map_err(|_| internal_error("update preview store is unavailable"))?;
            let preview = stored.get(preview_id).ok_or_else(|| {
                conflict_error("skill update preview expired; preview the update again")
            })?;
            if preview.skill_ids != ids {
                return Err(conflict_error(
                    "update selection changed; preview the update again",
                ));
            }
            stored
                .remove(preview_id)
                .expect("checked skill update preview")
                .plan
        };
        let summary = tendi_core::skills::format_update_plan(&plan);
        let can_apply = plan.can_apply();
        if !dry_run && !can_apply {
            return Err(conflict_error(
                "skill update has no applicable changes; preview the update again",
            ));
        }
        if dry_run {
            let preview_id = if can_apply {
                let id = self.next_preview_id("update")?;
                self.state
                    .update_preview
                    .lock()
                    .map_err(|_| internal_error("update preview store is unavailable"))?
                    .insert(
                        id.clone(),
                        SkillUpdatePreview {
                            skill_ids: ids.clone(),
                            plan: plan.clone(),
                        },
                    )
                    .map_err(conflict_error)?;
                Value::String(id)
            } else {
                Value::Null
            };
            return serde_json::from_value(json!({
                "summary": summary,
                "applied": false,
                "canApply": can_apply,
                "plan": plan,
                "previewId": preview_id,
                "skills": Value::Null
            }))
            .map_err(internal_error);
        }
        tendi_core::logging::global().info(
            "skill update many apply started",
            json!({
                "skillCount": ids.len(),
                "fileChangeCount": plan.file_changes.changes.len(),
                "gitUpdateCount": plan.git_updates.len(),
                "mergeIssueCount": plan.merge_issues.len(),
            }),
        );
        let before = self.skill_projection_for_ids(&ids)?;
        let refresh_ids = ids.clone();
        let extra_skill_dirs = skill_update_refresh_dirs(&plan);
        let store = self.open_store().map_err(core_error)?;
        let resolutions = request
            .resolutions
            .map(|resolutions| resolutions.extra)
            .unwrap_or_default();
        let prepared =
            tendi_core::skills::prepare_skill_update_plan_with_resolutions(&plan, &resolutions)
                .map_err(core_error)?;
        tendi_core::skills::apply_prepared_skill_update_plan_for_workspace(
            &store,
            &self.state.cwd,
            &prepared,
        )
        .map_err(core_error)?;
        let scan = self.refresh_skill_projection(before, &refresh_ids, &extra_skill_dirs)?;
        let updated = skills_matching_ids_or_paths(&scan.skills, &refresh_ids, &extra_skill_dirs);
        tendi_core::logging::global().info(
            "skill update many apply completed",
            json!({ "skillCount": ids.len(), "updatedCount": updated.len() }),
        );
        serde_json::from_value(json!({
                "summary": summary,
                "applied": true,
                "canApply": can_apply,
                "plan": plan,
                "previewId": Value::Null,
                "updated": updated
        }))
        .map_err(internal_error)
    }

    fn skills_delete_many(
        &self,
        request: runtime_schema::SkillsDeleteManyRequest,
    ) -> Result<runtime_schema::SkillsDeleteManyResponse, DaemonError> {
        let ids = request.skill_ids;
        required_request_texts(&ids, "skillIds")?;
        let store = self.open_store().map_err(core_error)?;
        let scan = self.skill_projection_for_ids(&ids)?;
        let plan =
            tendi_core::skills::plan_skill_delete_many_for_scan(&scan, &ids).map_err(core_error)?;
        let resources = tendi_core::coordination::acquire_file_resources(
            &tendi_core::skills::skill_delete_resource_paths(&plan),
        )
        .map_err(core_error)?;
        let summary = tendi_core::skills::format_delete_plan(&plan);
        let deleted_visibility_paths = plan
            .targets
            .iter()
            .filter(|target| target.kind == "directory")
            .map(|target| {
                target
                    .path
                    .canonicalize()
                    .unwrap_or_else(|_| target.path.clone())
            })
            .collect::<Vec<_>>();
        tendi_core::skills::apply_skill_delete_plan(&plan).map_err(core_error)?;
        let paths = plan
            .targets
            .iter()
            .map(|target| target.path.clone())
            .collect::<Vec<_>>();
        let cwd = self.state.cwd.clone();
        store
            .delete_skill_sources_for_workspace(&cwd, &paths, &deleted_visibility_paths)
            .map_err(core_error)?;
        self.invalidate_skill_projection(&paths)?;
        drop(resources);
        self.refresh_skill_projection(scan, &ids, &[])?;
        serde_json::from_value(json!({
            "summary": summary,
            "applied": true,
            "plan": plan,
            "previewId": Value::Null,
            "refreshRequired": false,
            "deleted": ids,
        }))
        .map_err(internal_error)
    }

    fn skills_marketplace_search(
        &self,
        request: runtime_schema::SkillsMarketplaceSearchRequest,
    ) -> Result<runtime_schema::SkillsMarketplaceSearchResponse, DaemonError> {
        required_request_text(&request.query, "query")?;
        let result = tendi_core::skill_marketplace::search(&request.query).map_err(core_error)?;
        serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
            .map_err(internal_error)
    }

    fn skill_files(
        &self,
        request: runtime_schema::SkillFilesRequest,
    ) -> Result<runtime_schema::SkillFilesResponse, DaemonError> {
        let started = Instant::now();
        let name = request.skill_name;
        let skill_path = PathBuf::from(request.skill_path);
        let files_started = Instant::now();
        let result =
            tendi_core::files::list_skill_files(&self.state.cwd, &name, Some(skill_path.as_path()))
                .map_err(core_error)?;
        let file_tree_ms = files_started.elapsed().as_secs_f64() * 1000.0;
        let entry_count = result.len();
        let encode_started = Instant::now();
        let response =
            serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
                .map_err(internal_error)?;
        let response_encode_ms = encode_started.elapsed().as_secs_f64() * 1000.0;
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if duration_ms >= 500.0 {
            tendi_core::logging::global().info(
                "slow skill files request stages",
                json!({
                    "fileTreeMs": file_tree_ms,
                    "responseEncodeMs": response_encode_ms,
                    "entryCount": entry_count,
                    "durationMs": duration_ms,
                }),
            );
        }
        Ok(response)
    }

    fn skill_file_read(
        &self,
        request: runtime_schema::SkillFileReadRequest,
    ) -> Result<runtime_schema::SkillFileReadResponse, DaemonError> {
        let started = Instant::now();
        let name = request.skill_name;
        let skill_path = PathBuf::from(request.skill_path);
        let relative_path = request.relative_path;
        let file_read_started = Instant::now();
        let result = tendi_core::files::read_skill_file(
            &self.state.cwd,
            &name,
            &relative_path,
            Some(skill_path.as_path()),
        )
        .map_err(core_error)?;
        let file_read_and_hash_ms = file_read_started.elapsed().as_secs_f64() * 1000.0;
        let encode_started = Instant::now();
        let response =
            serde_json::from_value(serde_json::to_value(result).map_err(internal_error)?)
                .map_err(internal_error)?;
        let response_encode_ms = encode_started.elapsed().as_secs_f64() * 1000.0;
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        if duration_ms >= 500.0 {
            tendi_core::logging::global().info(
                "slow skill file read request stages",
                json!({
                    "fileReadAndHashMs": file_read_and_hash_ms,
                    "responseEncodeMs": response_encode_ms,
                    "durationMs": duration_ms,
                }),
            );
        }
        Ok(response)
    }

    fn skill_context_for_id(
        &self,
        location_id: Option<&str>,
        skill_id: &str,
        scan: &tendi_core::skills::SkillScan,
    ) -> Result<(String, PathBuf), DaemonError> {
        let skill = scan
            .skills
            .iter()
            .find(|skill| tendi_core::skills::skill_matches_id(skill, skill_id))
            .ok_or_else(|| conflict_error(format!("unknown skill id: {skill_id}")))?;
        if let Some(location_id) = location_id {
            if let Some((located_skill, path)) = scan.find_skill_location_by_id(location_id) {
                if tendi_core::skills::skill_matches_id(located_skill, skill_id)
                    && path.path.is_dir()
                {
                    return Ok((skill.name.clone(), path.path.clone()));
                }
            }
            return Err(conflict_error(format!(
                "skill location is not registered for skill {skill_id}"
            )));
        }
        skill
            .paths
            .first()
            .map(|path| (skill.name.clone(), path.path.clone()))
            .filter(|(_, path)| path.is_dir())
            .ok_or_else(|| core_error(format!("skill {skill_id} has no readable location")))
    }

    fn finish_skill_write<T>(
        transaction: tendi_core::skills::SkillWriteTransaction,
        result: anyhow::Result<T>,
    ) -> Result<T, DaemonError> {
        match result {
            Ok(value) => {
                transaction.commit();
                Ok(value)
            }
            Err(error) => match transaction.rollback() {
                Ok(()) => Err(core_error(error)),
                Err(rollback_error) => Err(core_error(format!(
                    "{error:#}; skill materialization rollback failed: {rollback_error:#}"
                ))),
            },
        }
    }

    fn skill_file_save(
        &self,
        request: runtime_schema::SkillFileSaveRequest,
    ) -> Result<runtime_schema::SkillFileSaveResponse, DaemonError> {
        let skill_id = request.skill_id;
        let relative_path = request.relative_path;
        let expected_sha256 = request.expected_sha256;
        let content = request.content;
        let before = self.skill_projection_for_ids(std::slice::from_ref(&skill_id))?;
        let (name, cached) =
            self.skill_context_for_id(request.location_id.as_deref(), &skill_id, &before)?;
        let resources = tendi_core::coordination::acquire_file_resources(&[cached.clone()])
            .map_err(core_error)?;
        let materialization =
            tendi_core::skills::SkillWriteTransaction::prepare(std::slice::from_ref(&cached))
                .map_err(core_error)?;
        let result = Self::finish_skill_write(
            materialization,
            tendi_core::files::save_skill_file(
                &self.state.cwd,
                &name,
                &relative_path,
                &expected_sha256,
                &content,
                Some(cached.as_path()),
            ),
        )?;
        self.invalidate_skill_projection(std::slice::from_ref(&cached))?;
        drop(resources);
        let mut value = serde_json::to_value(result).map_err(internal_error)?;
        if tendi_core::files::skill_relative_path_affects_projection(&relative_path) {
            let scan =
                self.refresh_skill_projection(before, std::slice::from_ref(&skill_id), &[])?;
            if let Some(object) = value.as_object_mut() {
                let updated = scan
                    .skills
                    .into_iter()
                    .filter(|skill| tendi_core::skills::skill_matches_id(skill, &skill_id))
                    .collect::<Vec<_>>();
                object.insert(
                    "skills".to_string(),
                    serde_json::to_value(updated).map_err(internal_error)?,
                );
            }
        }
        serde_json::from_value(value).map_err(internal_error)
    }

    fn skill_file_create(
        &self,
        request: runtime_schema::SkillFileCreateRequest,
    ) -> Result<runtime_schema::SkillFileCreateResponse, DaemonError> {
        let skill_id = request.skill_id;
        let relative_path = request.relative_path;
        let before = self.skill_projection_for_ids(std::slice::from_ref(&skill_id))?;
        let (name, cached) =
            self.skill_context_for_id(request.location_id.as_deref(), &skill_id, &before)?;
        let resources = tendi_core::coordination::acquire_file_resources(&[cached.clone()])
            .map_err(core_error)?;
        let materialization =
            tendi_core::skills::SkillWriteTransaction::prepare(std::slice::from_ref(&cached))
                .map_err(core_error)?;
        let result = Self::finish_skill_write(
            materialization,
            tendi_core::files::create_skill_file(
                &self.state.cwd,
                &name,
                &relative_path,
                Some(cached.as_path()),
            ),
        )?;
        self.invalidate_skill_projection(std::slice::from_ref(&cached))?;
        drop(resources);
        self.skill_tree_mutation_response(
            &skill_id,
            &name,
            cached.as_path(),
            before,
            &[relative_path.as_str()],
            Some(result),
        )
    }

    fn skill_folder_create(
        &self,
        request: runtime_schema::SkillFolderCreateRequest,
    ) -> Result<runtime_schema::SkillFolderCreateResponse, DaemonError> {
        let skill_id = request.skill_id;
        let relative_path = request.relative_path;
        let before = self.skill_projection_for_ids(std::slice::from_ref(&skill_id))?;
        let (name, cached) =
            self.skill_context_for_id(request.location_id.as_deref(), &skill_id, &before)?;
        let resources = tendi_core::coordination::acquire_file_resources(&[cached.clone()])
            .map_err(core_error)?;
        let materialization =
            tendi_core::skills::SkillWriteTransaction::prepare(std::slice::from_ref(&cached))
                .map_err(core_error)?;
        Self::finish_skill_write(
            materialization,
            tendi_core::files::create_skill_folder(
                &self.state.cwd,
                &name,
                &relative_path,
                Some(cached.as_path()),
            ),
        )?;
        self.invalidate_skill_projection(std::slice::from_ref(&cached))?;
        drop(resources);
        self.skill_tree_mutation_response(
            &skill_id,
            &name,
            cached.as_path(),
            before,
            &[relative_path.as_str()],
            None,
        )
    }

    fn skill_path_rename(
        &self,
        request: runtime_schema::SkillPathRenameRequest,
    ) -> Result<runtime_schema::SkillPathRenameResponse, DaemonError> {
        let skill_id = request.skill_id;
        let from = request.from_relative_path;
        let to = request.to_relative_path;
        let before = self.skill_projection_for_ids(std::slice::from_ref(&skill_id))?;
        let (name, cached) =
            self.skill_context_for_id(request.location_id.as_deref(), &skill_id, &before)?;
        let resources = tendi_core::coordination::acquire_file_resources(&[cached.clone()])
            .map_err(core_error)?;
        let materialization =
            tendi_core::skills::SkillWriteTransaction::prepare(std::slice::from_ref(&cached))
                .map_err(core_error)?;
        Self::finish_skill_write(
            materialization,
            tendi_core::files::rename_skill_path(
                &self.state.cwd,
                &name,
                &from,
                &to,
                Some(cached.as_path()),
            ),
        )?;
        self.invalidate_skill_projection(std::slice::from_ref(&cached))?;
        drop(resources);
        self.skill_tree_mutation_response(
            &skill_id,
            &name,
            cached.as_path(),
            before,
            &[from.as_str(), to.as_str()],
            None,
        )
    }

    fn skill_path_delete(
        &self,
        request: runtime_schema::SkillPathDeleteRequest,
    ) -> Result<runtime_schema::SkillPathDeleteResponse, DaemonError> {
        let skill_id = request.skill_id;
        let relative_path = request.relative_path;
        let before = self.skill_projection_for_ids(std::slice::from_ref(&skill_id))?;
        let (name, cached) =
            self.skill_context_for_id(request.location_id.as_deref(), &skill_id, &before)?;
        let resources = tendi_core::coordination::acquire_file_resources(&[cached.clone()])
            .map_err(core_error)?;
        let materialization =
            tendi_core::skills::SkillWriteTransaction::prepare(std::slice::from_ref(&cached))
                .map_err(core_error)?;
        Self::finish_skill_write(
            materialization,
            tendi_core::files::delete_skill_path(
                &self.state.cwd,
                &name,
                &relative_path,
                Some(cached.as_path()),
            ),
        )?;
        self.invalidate_skill_projection(std::slice::from_ref(&cached))?;
        drop(resources);
        self.skill_tree_mutation_response(
            &skill_id,
            &name,
            cached.as_path(),
            before,
            &[relative_path.as_str()],
            None,
        )
    }

    fn skill_tree_mutation_response(
        &self,
        skill_id: &str,
        name: &str,
        skill_dir: &Path,
        before: tendi_core::skills::SkillScan,
        relative_paths: &[&str],
        write: Option<tendi_core::files::SkillFileWriteResult>,
    ) -> Result<runtime_schema::SkillFileMutationResponse, DaemonError> {
        let files = tendi_core::files::list_skill_files(&self.state.cwd, name, Some(skill_dir))
            .map_err(core_error)?;
        let mut value = if let Some(write) = write {
            serde_json::to_value(write).map_err(internal_error)?
        } else {
            Value::Object(serde_json::Map::new())
        };
        let object = value
            .as_object_mut()
            .ok_or_else(|| internal_error("skill mutation response must be an object"))?;
        object.insert(
            "files".to_string(),
            serde_json::to_value(files).map_err(internal_error)?,
        );
        if relative_paths
            .iter()
            .any(|path| tendi_core::files::skill_relative_path_affects_projection(path))
        {
            let ids = [skill_id.to_string()];
            let scan = self.refresh_skill_projection(before, &ids, &[])?;
            let updated = scan
                .skills
                .into_iter()
                .filter(|skill| tendi_core::skills::skill_matches_id(skill, skill_id))
                .collect::<Vec<_>>();
            object.insert(
                "skills".to_string(),
                serde_json::to_value(updated).map_err(internal_error)?,
            );
        }
        serde_json::from_value(value).map_err(internal_error)
    }

    fn skill_projection_revision(&self) -> Result<tendi_core::Revision, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let scope = daemon_scope_key(self)?;
        Ok(store
            .projection_head(&scope, "skills")
            .map_err(core_error)?
            .map(|head| head.revision)
            .unwrap_or(tendi_core::Revision::ZERO))
    }

    fn cache_skill_update_check(
        &self,
        projection_revision: tendi_core::Revision,
        scan: &tendi_core::skills::SkillScan,
        reports: &[tendi_core::skills::SkillUpdateReport],
    ) -> Result<(), DaemonError> {
        let skill_fingerprints = scan
            .skills
            .iter()
            .map(|skill| (skill.id.clone(), skill_update_fingerprint(skill)))
            .collect();
        self.state
            .skill_update_check
            .lock()
            .map_err(|_| internal_error("skill update check cache is unavailable"))?
            .replace(SkillUpdateCheckCache {
                projection_revision,
                reports: reports.to_vec(),
                skill_fingerprints,
                checked_at: Instant::now(),
            });
        Ok(())
    }

    fn plan_skill_updates_for_selection(
        &self,
        scan: &tendi_core::skills::SkillScan,
        ids: &[String],
        store: &tendi_core::storage::Store,
    ) -> Result<(tendi_core::skills::SkillUpdatePlan, bool), DaemonError> {
        let reports = self.cached_skill_update_reports(scan, ids)?;
        let used_cached_reports = reports.is_some();
        let plan = match reports {
            Some(reports) => {
                tendi_core::skills::plan_skill_updates_many_for_scan_in_workspace_with_store_and_reports(
                    scan, ids, &self.state.cwd, store, &reports,
                )
            }
            None => tendi_core::skills::plan_skill_updates_many_for_scan_in_workspace_with_store(
                scan, ids, &self.state.cwd, store,
            ),
        }
        .map_err(core_error)?;
        Ok((plan, used_cached_reports))
    }

    fn cached_skill_update_reports(
        &self,
        scan: &tendi_core::skills::SkillScan,
        skill_ids: &[String],
    ) -> Result<Option<Vec<tendi_core::skills::SkillUpdateReport>>, DaemonError> {
        let revision = self.skill_projection_revision()?;
        self.cached_skill_update_reports_at_revision(
            scan,
            skill_ids,
            revision,
            SkillUpdateCacheUse::Preview,
        )
    }

    fn cached_skill_update_reports_at_revision(
        &self,
        scan: &tendi_core::skills::SkillScan,
        skill_ids: &[String],
        revision: tendi_core::Revision,
        usage: SkillUpdateCacheUse,
    ) -> Result<Option<Vec<tendi_core::skills::SkillUpdateReport>>, DaemonError> {
        let selected_ids = scan
            .skills
            .iter()
            .filter(|skill| {
                skill_ids
                    .iter()
                    .any(|id| tendi_core::skills::skill_matches_id(skill, id))
            })
            .map(|skill| skill.id.as_str())
            .collect::<BTreeSet<_>>();
        let cache = self
            .state
            .skill_update_check
            .lock()
            .map_err(|_| internal_error("skill update check cache is unavailable"))?;
        let Some(cache) = cache.as_ref() else {
            tendi_core::logging::global().warn(
                "skill update report cache miss",
                json!({
                    "reason": "empty",
                    "requestedSkillCount": skill_ids.len(),
                    "selectedSkillCount": selected_ids.len(),
                    "projectionRevision": revision,
                }),
            );
            return Ok(None);
        };
        let downloaded_preview = matches!(usage, SkillUpdateCacheUse::Preview)
            && selected_ids.iter().all(|id| {
                cache
                    .reports
                    .iter()
                    .any(|report| report.id == *id && report.source_files.is_some())
            });
        if cache.checked_at.elapsed() > SKILL_UPDATE_REPORT_CACHE_TTL && !downloaded_preview {
            tendi_core::logging::global().info(
                "skill update report cache miss",
                json!({
                    "reason": "expired",
                    "ageMs": cache.checked_at.elapsed().as_secs_f64() * 1000.0,
                    "cacheTtlMs": SKILL_UPDATE_REPORT_CACHE_TTL.as_secs_f64() * 1000.0,
                }),
            );
            return Ok(None);
        }
        let revision_matches = cache.projection_revision == revision;
        let selected_ids_present = selected_ids
            .iter()
            .all(|id| cache.reports.iter().any(|report| report.id == *id));
        let selected_skills_unchanged = scan
            .skills
            .iter()
            .filter(|skill| selected_ids.contains(skill.id.as_str()))
            .all(|skill| {
                cache
                    .skill_fingerprints
                    .get(&skill.id)
                    .is_some_and(|fingerprint| fingerprint == &skill_update_fingerprint(skill))
            });
        if selected_ids.is_empty() || !selected_ids_present || !selected_skills_unchanged {
            let reason = if !selected_skills_unchanged {
                "selected-skill-changed"
            } else if selected_ids.is_empty() {
                "selected-skills-not-found"
            } else {
                "reports-incomplete"
            };
            tendi_core::logging::global().warn(
                "skill update report cache miss",
                json!({
                    "reason": reason,
                    "requestedSkillCount": skill_ids.len(),
                    "selectedSkillCount": selected_ids.len(),
                    "cachedReportCount": cache.reports.len(),
                    "cachedProjectionRevision": cache.projection_revision,
                    "projectionRevision": revision,
                }),
            );
            return Ok(None);
        }
        if !revision_matches {
            tendi_core::logging::global().info(
                "skill update report cache reused after unrelated projection change",
                json!({
                    "requestedSkillCount": skill_ids.len(),
                    "selectedSkillCount": selected_ids.len(),
                    "cachedProjectionRevision": cache.projection_revision,
                    "projectionRevision": revision,
                }),
            );
        }
        tendi_core::logging::global().info(
            "skill update report cache hit",
            json!({
                "requestedSkillCount": skill_ids.len(),
                "selectedSkillCount": selected_ids.len(),
                "cachedReportCount": cache.reports.len(),
                "projectionRevision": revision,
                "downloadedPreview": downloaded_preview,
            }),
        );
        Ok(Some(cache.reports.clone()))
    }

    fn cached_skill_projection_with_revision(
        &self,
    ) -> Result<(tendi_core::skills::SkillScan, tendi_core::Revision), DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let (revision, scan) = store
            .read_cached_projection_with_revision::<tendi_core::skills::SkillScan>(
                "skills",
                &self.state.cwd,
            )
            .map_err(core_error)?;
        if let Some(scan) = scan {
            if store
                .projection_status("skills", &self.state.cwd)
                .map_err(core_error)?
                != tendi_core::storage::ProjectionStatus::Fresh
            {
                self.schedule_projection_refresh("skills");
            }
            return Ok((scan, revision));
        }
        drop(store);
        let scan = self.refresh_pending_skills()?;
        let revision = self.skill_projection_revision()?;
        Ok((scan, revision))
    }

    fn skill_projection(&self) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        if let Some(scan) = store
            .list_skills_for_workspace(&self.state.cwd)
            .map_err(core_error)?
        {
            return Ok(scan);
        }
        self.refresh_pending_skills()
    }

    fn refresh_pending_skills(&self) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let roots = Self::registered_project_roots(&store).map_err(core_error)?;
        for _ in 0..16 {
            let receipt = store
                .read_projection_refresh_state::<tendi_core::skills::SkillScan>(
                    "skills",
                    &self.state.cwd,
                )
                .map_err(core_error)?;
            let full = receipt.full_refresh
                || (receipt.resources.is_empty()
                    && store
                        .projection_status("skills", &self.state.cwd)
                        .map_err(core_error)?
                        != tendi_core::storage::ProjectionStatus::Fresh);
            let scan = match receipt.snapshot {
                Some(cached) => tendi_core::skills::refresh_dirty_skill_projection(
                    &self.state.cwd,
                    &store,
                    cached,
                    &receipt.resources,
                    full,
                    &roots,
                ),
                None => tendi_core::skills::scan_skills_for_project_roots_with_store(
                    &self.state.cwd,
                    &store,
                    &roots,
                ),
            }
            .map_err(core_error)?;
            if store
                .save_skills_for_workspace_if_revision(&self.state.cwd, &scan, receipt.revision)
                .map_err(core_error)?
            {
                if let Err(error) = self.configure_skill_watcher(&scan) {
                    tendi_core::logging::global().warn(
                        "skill watcher registration failed",
                        json!({"error":error.message}),
                    );
                }
                return Ok(scan);
            }
        }
        Err(conflict_error(
            "skill resources changed repeatedly during refresh",
        ))
    }

    fn skill_projection_for_mutation(&self) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        self.skill_projection()
    }

    fn skill_projection_for_preview(
        &self,
        source_paths: &[PathBuf],
    ) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let cwd = self.state.cwd.clone();
        let store = self.open_store().map_err(core_error)?;
        if let Some(scan) = store.list_skills_for_workspace(&cwd).map_err(core_error)? {
            return Ok(scan);
        }

        let cached = self.skill_projection()?;
        for source_path in source_paths {
            if cached
                .skills
                .iter()
                .find(|skill| skill.paths.iter().any(|path| path.path == *source_path))
                .is_none()
            {
                return Err(conflict_error(
                    "skills list is stale; refresh skills before previewing this location change",
                ));
            }
        }
        Ok(cached)
    }

    fn skill_projection_for_ids(
        &self,
        ids: &[String],
    ) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let cached = self.skill_projection_for_mutation()?;
        let scan = if ids.iter().all(|id| {
            cached
                .skills
                .iter()
                .any(|skill| tendi_core::skills::skill_matches_id(skill, id))
        }) {
            cached
        } else {
            self.skill_projection()?
        };
        Self::validate_skill_projection_ids(scan, ids)
    }

    fn skill_projection_for_read_ids(
        &self,
        ids: &[String],
    ) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let (scan, _) = self.cached_skill_projection_with_revision()?;
        Self::validate_skill_projection_ids(scan, ids)
    }

    fn validate_skill_projection_ids(
        scan: tendi_core::skills::SkillScan,
        ids: &[String],
    ) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let missing = ids
            .iter()
            .filter(|id| {
                !scan
                    .skills
                    .iter()
                    .any(|skill| tendi_core::skills::skill_matches_id(skill, id))
            })
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Err(conflict_error(format!(
                "unknown skill id(s): {}",
                missing.join(", ")
            )));
        }
        Ok(scan)
    }

    fn refresh_skill_projection(
        &self,
        before: tendi_core::skills::SkillScan,
        skill_ids: &[String],
        extra_skill_dirs: &[PathBuf],
    ) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        let mut changed = extra_skill_dirs.to_vec();
        changed.extend(
            before
                .skills
                .iter()
                .filter(|skill| {
                    skill_ids
                        .iter()
                        .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                })
                .flat_map(|skill| skill.paths.iter().map(|path| path.path.clone())),
        );
        if !changed.is_empty() {
            self.invalidate_skill_projection(&changed)?;
        }
        let scan = self.refresh_pending_skills()?;
        let store = self.open_store().map_err(core_error)?;
        let scan = tendi_core::skills::refresh_skill_scan_for_workspace(
            &self.state.cwd,
            &store,
            scan,
            skill_ids,
            extra_skill_dirs,
        )
        .map_err(core_error)?;
        let scope = daemon_scope_key(self)?;
        let revision = store
            .projection_head(&scope, "skills")
            .map_err(core_error)?
            .map(|head| head.revision)
            .unwrap_or(tendi_core::Revision::ZERO);
        if !store
            .save_skills_for_workspace_if_revision(&self.state.cwd, &scan, revision)
            .map_err(core_error)?
        {
            return Err(conflict_error(
                "skill projection changed during refresh; refresh remains pending",
            ));
        }
        self.schedule_skill_reconciliation();
        Ok(scan)
    }

    fn scan_and_persist(&self) -> Result<tendi_core::skills::SkillScan, DaemonError> {
        self.invalidate_skill_projection(&[])?;
        let scan = self.refresh_pending_skills()?;
        self.schedule_skill_reconciliation();
        Ok(scan)
    }

    fn invalidate_skill_projection(&self, paths: &[PathBuf]) -> Result<(), DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let _projection = tendi_core::coordination::ResourceLease::acquire(
            store.path(),
            &tendi_core::coordination::shared_projection_key("skills"),
        )
        .map_err(core_error)?;
        store
            .invalidate_projection_resources("skills", &self.state.cwd, paths, true)
            .map_err(core_error)?;
        self.clear_skill_reconciliation_backoff(&self.state.cwd);
        Ok(())
    }

    fn invalidate_config_projections(&self) -> Result<(), DaemonError> {
        let store = self.open_store().map_err(core_error)?;
        let _skills_projection = tendi_core::coordination::ResourceLease::acquire(
            store.path(),
            &tendi_core::coordination::shared_projection_key("skills"),
        )
        .map_err(core_error)?;
        for domain in ["mcp", "hooks", "skills"] {
            store
                .invalidate_projection_resources(domain, &self.state.cwd, &[], domain == "skills")
                .map_err(core_error)?;
            self.schedule_projection_refresh(domain);
        }
        self.schedule_skill_reconciliation();
        Ok(())
    }

    fn schedule_skill_reconciliation(&self) {
        self.schedule_skill_reconciliation_for_scope(self.state.cwd.clone());
    }

    fn schedule_skill_reconciliation_for_scope(&self, workspace: PathBuf) {
        if !self.state.background_enabled || self.is_shutting_down() {
            return;
        }
        let workspace = tendi_core::storage::canonical_workspace_root(&workspace);
        if !self.skill_reconciliation_retry_ready(&workspace) {
            return;
        }
        let key = format!("skills-reconcile:{}", workspace.display());
        if !self
            .state
            .projection_refreshes
            .lock()
            .map(|mut pending| pending.insert(key.clone()))
            .unwrap_or(false)
        {
            return;
        }
        let cleanup_daemon = self.clone();
        let cleanup_key = key.clone();
        let cleanup = rpc_admission::Cleanup(Some(Box::new(move || {
            cleanup_daemon.clear_projection_refresh(&cleanup_key)
        })));
        let daemon = self.clone();
        let step_workspace = workspace.clone();
        let step = request_scheduler::Step::acquire(
            request_scheduler::Workload::Compute,
            Vec::new(),
            move || {
                // Keep cleanup owned by the last continuation, including rejection.
                Ok(daemon.reconciliation_step_with_cleanup(step_workspace, cleanup))
            },
        );
        let operation = tendi_core::OperationId::new(format!(
            "skills-reconcile-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
        .expect("reconciliation operation id is valid");
        tendi_core::logging::global().info(
            "skill reconciliation scheduled",
            json!({
                "operationId": operation.as_str(),
                "workspace": workspace,
                "resourceMode": "scope",
            }),
        );
        let rejected_daemon = self.clone();
        let rejected_key = key.clone();
        let rejected_workspace = workspace.clone();
        if let Err(error) = self.state.requests.submit_with_rejection(
            operation,
            step,
            Arc::new(AtomicBool::new(false)),
            move |error| {
                // The durable dirty receipt remains authoritative. Drop only
                // the in-memory claim so recovery can enqueue this scope again
                // after the backoff window.
                rejected_daemon
                    .record_skill_reconciliation_failure(&rejected_workspace, &error.to_string());
                rejected_daemon.clear_projection_refresh(&rejected_key);
                tendi_core::logging::global().warn(
                    "skill reconciliation admission rejected",
                    json!({ "workspace": rejected_workspace, "error": error.to_string() }),
                );
            },
        ) {
            tendi_core::logging::global().warn(
                "skill reconciliation scheduling failed",
                json!({ "workspace": workspace, "error": error.to_string() }),
            );
        }
    }

    fn refresh_backup_projections(&self) -> Result<(), DaemonError> {
        self.refresh_pending_skills()?;
        self.rules_projection()?;
        self.hooks_projection()?;
        self.refresh_mcp_projection()?;
        Ok(())
    }

    fn next_preview_id(&self, kind: &str) -> Result<String, DaemonError> {
        let mut sequence = self
            .state
            .preview_sequence
            .lock()
            .map_err(|_| internal_error("preview sequence is unavailable"))?;
        let id = format!("daemon-{kind}-{}", *sequence);
        *sequence += 1;
        Ok(id)
    }

    fn skill_add_options(
        &self,
        request: &runtime_schema::SkillsAddRequest,
    ) -> Result<tendi_core::skills::SkillAddOptions, DaemonError> {
        required_request_text(&request.source, "source")?;
        required_request_text(&request.target, "target")?;
        required_request_text(&request.scope, "scope")?;
        request_text_items(&request.skills, "skills")?;
        let source = request.source.clone();
        let source = if source.trim() == tendi_core::bundled_skill::INSTALL_SOURCE {
            tendi_core::bundled_skill::source_path()
                .map_err(core_error)?
                .to_string_lossy()
                .into_owned()
        } else {
            source
        };
        Ok(tendi_core::skills::SkillAddOptions {
            source,
            target: request
                .target
                .parse()
                .map_err(|error| invalid_argument(format!("invalid skill target: {error}")))?,
            scope: request
                .scope
                .parse()
                .map_err(|error| invalid_argument(format!("invalid skill scope: {error}")))?,
            skills: request.skills.clone(),
            copy: request.copy,
            overwrite: request.overwrite,
            visibility: skill_visibility_from_request(request.visibility),
        })
    }
}

fn skill_update_fingerprint(skill: &tendi_core::skills::SkillRecord) -> String {
    format!("{}:{:?}", skill.id, skill.paths)
}

fn should_record_runtime_operation(method: &str, params: &Value) -> bool {
    !matches!(
        method,
        "session_transcript" | "session_transcript_locator" | "session_transcript_search"
    ) && !(method == "skills_update_many"
        && params
            .get("dryRun")
            .and_then(Value::as_bool)
            .unwrap_or(false))
}

fn runtime_operation_input_revision(
    store: &tendi_core::storage::Store,
    scope: &tendi_core::ScopeKey,
    method: &str,
) -> tendi_core::Revision {
    let domain = if method.starts_with("skills_") {
        "skills"
    } else if method.starts_with("sessions_") || method == "session_transcript" {
        "sessions"
    } else if method.starts_with("rules_") || method.starts_with("rule_") {
        "rules"
    } else if method.starts_with("hooks_") || method.starts_with("hook_") {
        "hooks"
    } else if method.starts_with("mcp_") {
        "mcp"
    } else {
        "sessions"
    };
    store
        .projection_head(scope, domain)
        .ok()
        .flatten()
        .map(|head| head.revision)
        .unwrap_or(tendi_core::Revision::ZERO)
}

fn skill_update_refresh_ids(
    scan: &tendi_core::skills::SkillScan,
    plan: &tendi_core::skills::SkillUpdatePlan,
) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for update in &plan.source_updates {
        if let Some(skill) = scan.skills.iter().find(|skill| {
            skill
                .paths
                .iter()
                .any(|path| path.path == update.skill_path)
        }) {
            ids.insert(skill.id.clone());
        }
    }
    for change in &plan.file_changes.changes {
        for skill in &scan.skills {
            if skill
                .paths
                .iter()
                .any(|path| change.path.starts_with(&path.path))
            {
                ids.insert(skill.id.clone());
            }
        }
    }
    for action in &plan.git_updates {
        for target in &action.materialized_targets {
            if let Some(skill) = scan
                .skills
                .iter()
                .find(|skill| skill.paths.iter().any(|path| path.path == target.target))
            {
                ids.insert(skill.id.clone());
            }
        }
    }
    ids.into_iter().collect()
}

fn skill_update_refresh_dirs(plan: &tendi_core::skills::SkillUpdatePlan) -> Vec<PathBuf> {
    plan.git_updates
        .iter()
        .flat_map(|action| {
            action
                .materialized_targets
                .iter()
                .map(|target| target.target.clone())
        })
        .chain(
            plan.directory_updates
                .iter()
                .map(|update| update.target.clone()),
        )
        .collect()
}

fn session_scan_is_current(
    generation: u64,
    observed_revision: u64,
    completed_revision: u64,
) -> bool {
    generation != 0 && observed_revision == completed_revision
}

fn session_scan_start_response(
    generation: u64,
    started: bool,
) -> runtime_schema::SessionScanStartResponse {
    runtime_schema::SessionScanStartResponse {
        generation,
        started,
    }
}

fn session_root_priority(root: &Path) -> u8 {
    tendi_core::session_root_priority(root)
}

fn run_session_scan(
    daemon: &Daemon,
    generation: u64,
    additional_session_roots: &[PathBuf],
    operation_id: &tendi_core::OperationId,
) -> Result<(), DaemonError> {
    let started = Instant::now();
    let scan_started_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let store = daemon.open_store().map_err(core_error)?;
    let scope_key = daemon_scope_key(daemon)?;
    let last_scan_at = store
        .sessions_last_scan_at_for_scope(&scope_key)
        .map_err(core_error)?;
    let cache = store
        .session_scan_cache_for_scope(&scope_key)
        .map_err(core_error)?;
    let mut scanned = 0;
    let mut roots =
        tendi_core::sessions::session_watch_roots(&daemon.state.cwd, additional_session_roots);
    roots.sort_by_key(|root| session_root_priority(root));
    for root in roots {
        let recent_paths = tendi_core::sessions::recent_session_paths_in_root(&root, last_scan_at);
        for paths in recent_paths.chunks(SESSION_SCAN_BATCH_SIZE) {
            let report = tendi_core::sessions::scan_session_paths(paths, &cache);
            let analytics_sessions = report.sessions.clone();
            let base_revision = store
                .projection_head(&scope_key, "sessions")
                .map_err(core_error)?
                .map(|head| head.revision)
                .unwrap_or(tendi_core::Revision::ZERO);
            let upserts = store
                .apply_session_delta_and_resolve_projects_for_scope(&scope_key, &report.sessions)
                .map_err(core_error)?;
            let revision = store
                .projection_head(&scope_key, "sessions")
                .map_err(core_error)?
                .map(|head| head.revision)
                .unwrap_or(base_revision);
            scanned += paths.len();
            daemon.emit_revisioned_event(
                SESSION_SCAN_EVENT,
                &scope_key,
                "sessions",
                operation_id,
                base_revision,
                revision,
                None,
                runtime_event(
                    SESSION_SCAN_EVENT,
                    json!({
                        "generation": generation,
                        "phase": "recent",
                        "upserts": upserts,
                        "deleted": [],
                        "scanned": scanned,
                        "complete": false,
                        "error": Value::Null,
                    }),
                ),
            );
            let _ = daemon
                .state
                .session_runtime
                .analytics_tx
                .send(AnalyticsRefreshJob {
                    phase: "recent",
                    scope_key: scope_key.clone(),
                    sessions: analytics_sessions,
                });
        }
    }
    daemon.emit_event(
        SESSION_SCAN_EVENT,
        runtime_event(
            SESSION_SCAN_EVENT,
            json!({
                "generation": generation,
                "phase": "recent",
                "upserts": [],
                "deleted": [],
                "scanned": scanned,
                "complete": true,
                "error": Value::Null,
            }),
        ),
    );

    let recent_duration = started.elapsed();
    let cache = store
        .session_scan_cache_for_scope(&scope_key)
        .map_err(core_error)?;
    let report = tendi_core::sessions::scan_sessions_with_additional_roots_cached(
        &daemon.state.cwd,
        additional_session_roots,
        &cache,
    )
    .map_err(core_error)?;
    let backfill_duration = started.elapsed() - recent_duration;
    let base_revision = store
        .projection_head(&scope_key, "sessions")
        .map_err(core_error)?
        .map(|head| head.revision)
        .unwrap_or(tendi_core::Revision::ZERO);
    let changed_sessions = store
        .persist_session_scan_for_scope(&scope_key, &report, &cache, scan_started_at)
        .map_err(core_error)?;
    let changed_count = changed_sessions.len();
    let revision = store
        .projection_head(&scope_key, "sessions")
        .map_err(core_error)?
        .map(|head| head.revision)
        .unwrap_or(base_revision);
    // Requeue the complete scan so interrupted analytics backfills resume on
    // the next scan. Unchanged analytics records are skipped by the refresh.
    let analytics_sessions = report.sessions.clone();
    daemon.emit_revisioned_event(
        SESSION_SCAN_EVENT,
        &scope_key,
        "sessions",
        operation_id,
        base_revision,
        revision,
        None,
        runtime_event(
            SESSION_SCAN_EVENT,
            json!({
                "generation": generation,
                "phase": "backfill",
                "upserts": [],
                "deleted": [],
                "scanned": report.sessions.len(),
                "complete": true,
                "error": Value::Null,
            }),
        ),
    );
    let _ = daemon
        .state
        .session_runtime
        .analytics_tx
        .send(AnalyticsRefreshJob {
            phase: "backfill",
            scope_key: scope_key.clone(),
            sessions: analytics_sessions,
        });
    tendi_core::logging::global().info(
        "session scan completed",
        json!({
            "scopeKey": scope_key,
            "recentPaths": scanned,
            "totalSessions": report.sessions.len(),
            "changedSessions": changed_count,
            "recentMs": recent_duration.as_secs_f64() * 1000.0,
            "backfillMs": backfill_duration.as_secs_f64() * 1000.0,
            "totalMs": started.elapsed().as_secs_f64() * 1000.0,
        }),
    );
    Ok(())
}

fn daemon_scope_key(daemon: &Daemon) -> Result<tendi_core::ScopeKey, DaemonError> {
    tendi_core::storage::workspace_scope_key(&daemon.state.cwd)
        .map_err(|error| core_error(anyhow::anyhow!(error)))
}

fn event_projection_domain(event: &str, payload: &Value) -> Option<String> {
    match event {
        SESSION_SCAN_EVENT => Some("sessions".to_string()),
        ANALYTICS_PROGRESS_EVENT | ANALYTICS_REVISION_EVENT => Some("analytics".to_string()),
        SKILL_UPDATE_EVENT | SKILL_CHANGED_EVENT => Some("skills".to_string()),
        PROJECTION_CHANGED_EVENT => payload
            .get("domain")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn existing_watch_directory(path: &Path) -> Option<PathBuf> {
    let mut directory = path.parent()?.to_path_buf();
    while !directory.is_dir() {
        directory = directory.parent()?.to_path_buf();
    }
    Some(directory)
}

fn config_watch_loop(daemon: Daemon, receiver: Receiver<notify::Result<Event>>) {
    let mut pending = BTreeSet::new();
    let mut pending_since = None;
    loop {
        if daemon.is_shutting_down() || daemon.is_storage_degraded() {
            break;
        }
        let wait = pending_since
            .map(|since: Instant| CONFIG_WATCH_DEBOUNCE.saturating_sub(since.elapsed()))
            .unwrap_or(CONFIG_WATCH_DEBOUNCE);
        match receiver.recv_timeout(wait) {
            Ok(Ok(event)) => {
                let watched_paths = daemon.config_watch_paths();
                for path in &watched_paths {
                    let parent = path.parent();
                    if event.paths.iter().any(|changed| {
                        changed == path || parent.is_some_and(|parent| changed == parent)
                    }) {
                        pending.insert(path.clone());
                    }
                    if parent.is_some_and(Path::is_dir) {
                        let _ = daemon.register_config_watch_path(path);
                    }
                }
                if !pending.is_empty() {
                    pending_since = Some(Instant::now());
                }
                continue;
            }
            Ok(Err(error)) => {
                tendi_core::logging::global().error(
                    "config watcher failed",
                    json!({ "error": error.to_string() }),
                );
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if pending.is_empty() {
            continue;
        }
        pending_since = None;
        let paths = std::mem::take(&mut pending).into_iter().collect::<Vec<_>>();
        if let Err(error) = daemon.invalidate_config_projections() {
            tendi_core::logging::global().warn(
                "config projection invalidation failed",
                json!({"error": error.message}),
            );
        }
        for path in paths {
            match tendi_core::config::read_agent_config(&path) {
                Ok(snapshot) => daemon.emit_event(
                    CONFIG_CHANGED_EVENT,
                    runtime_event(
                        CONFIG_CHANGED_EVENT,
                        serde_json::to_value(snapshot).expect("config event serializes"),
                    ),
                ),
                Err(error) => tendi_core::logging::global().warn(
                    "config change snapshot failed",
                    json!({ "path": path, "error": error.to_string() }),
                ),
            }
        }
    }
}

fn skill_watch_loop(daemon: Daemon, receiver: Receiver<notify::Result<Event>>) {
    let mut pending = BTreeSet::new();
    let mut pending_since = None;
    loop {
        if daemon.is_shutting_down() || daemon.is_storage_degraded() {
            break;
        }
        let wait = pending_since
            .map(|since: Instant| SKILL_WATCH_DEBOUNCE.saturating_sub(since.elapsed()))
            .unwrap_or(SKILL_WATCH_DEBOUNCE);
        match receiver.recv_timeout(wait) {
            Ok(Ok(event)) => {
                pending.extend(
                    event
                        .paths
                        .into_iter()
                        .filter(|path| !is_skill_watcher_transient_path(path)),
                );
                if !pending.is_empty() {
                    pending_since = Some(Instant::now());
                }
                continue;
            }
            Ok(Err(error)) => {
                tendi_core::logging::global().error(
                    "skill watcher failed",
                    json!({ "error": error.to_string() }),
                );
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if pending.is_empty() {
            continue;
        }
        pending_since = None;
        let paths = std::mem::take(&mut pending).into_iter().collect::<Vec<_>>();
        if let Err(error) = daemon.reconcile_skill_visibility_after_external_change(&paths) {
            tendi_core::logging::global().warn(
                "skill visibility reconciliation failed",
                json!({ "error": error.message }),
            );
        }
        let paths = paths
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        daemon.emit_event(
            SKILL_CHANGED_EVENT,
            runtime_event(SKILL_CHANGED_EVENT, json!({ "paths": paths })),
        );
    }
}

fn rule_watch_loop(daemon: Daemon, receiver: Receiver<notify::Result<Event>>) {
    let mut pending = BTreeSet::new();
    let mut pending_since = None;
    loop {
        if daemon.is_shutting_down() || daemon.is_storage_degraded() {
            break;
        }
        let wait = pending_since
            .map(|since: Instant| CONFIG_WATCH_DEBOUNCE.saturating_sub(since.elapsed()))
            .unwrap_or(CONFIG_WATCH_DEBOUNCE);
        match receiver.recv_timeout(wait) {
            Ok(Ok(event)) => {
                for changed in event.paths {
                    pending.extend(daemon.rule_paths_for_watch_event(&changed));
                }
                if !pending.is_empty() {
                    pending_since = Some(Instant::now());
                }
                continue;
            }
            Ok(Err(error)) => {
                tendi_core::logging::global()
                    .warn("rule watcher failed", json!({"error": error.to_string()}));
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if pending.is_empty() {
            continue;
        }
        pending_since = None;
        let paths = std::mem::take(&mut pending).into_iter().collect::<Vec<_>>();
        let invalidated = daemon.open_store().map_err(core_error).and_then(|store| {
            store
                .invalidate_projection_resources("rules", &daemon.state.cwd, &paths, true)
                .map_err(core_error)
        });
        match invalidated {
            Ok(()) => daemon.schedule_projection_refresh("rules"),
            Err(error) => tendi_core::logging::global().warn(
                "rule projection invalidation failed",
                json!({"paths": paths, "error": error.message}),
            ),
        }
    }
}

fn is_skill_watcher_transient_path(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| name.contains(".tendi-tmp-"))
    })
}

fn projection_recovery_loop(daemon: Daemon) {
    let mut retry_delay = DATABASE_RECOVERY_RETRY_INITIAL;
    let mut store = None;
    while !daemon.is_shutting_down() && !daemon.is_storage_degraded() {
        let scopes = (|| {
            if store.is_none() {
                store = Some(daemon.open_store()?);
            }
            store
                .as_ref()
                .expect("projection recovery store was opened")
                .pending_projection_scopes("skills")
        })();
        match scopes {
            Ok(scopes) => {
                retry_delay = DATABASE_RECOVERY_RETRY_INITIAL;
                for scope in scopes {
                    if daemon.skill_reconciliation_retry_ready(&scope) {
                        daemon.schedule_skill_reconciliation_for_scope(scope);
                    }
                }
            }
            Err(error) => {
                store = None;
                if tendi_core::storage::is_database_recovery_error(&error) {
                    daemon.recover_storage_cause(&error);
                } else {
                    tendi_core::logging::global().warn(
                        "projection recovery enumeration failed",
                        json!({"error":error.to_string()}),
                    );
                }
                retry_delay =
                    std::cmp::min(retry_delay.saturating_mul(2), DATABASE_RECOVERY_RETRY_MAX);
            }
        }
        sleep_worker_retry(&daemon, retry_delay);
    }
}

fn session_watch_loop(daemon: Daemon, receiver: Receiver<notify::Result<Event>>) {
    let runtime = Arc::clone(&daemon.state.session_runtime);
    let mut pending = BTreeSet::new();
    let mut pending_since = None;
    let mut pending_live_previews = BTreeSet::new();
    let mut live_preview_since = None;
    loop {
        if daemon.is_shutting_down() || daemon.is_storage_degraded() {
            break;
        }
        if let Some(paths) = take_due_session_watch_retries(&runtime) {
            pending.extend(paths);
            pending_since.get_or_insert_with(Instant::now);
        }
        match receiver.recv_timeout(SESSION_WATCH_DEBOUNCE) {
            Ok(Ok(event)) => {
                let mut relevant = false;
                let mut relevant_paths = Vec::new();
                let event_paths = event.paths;
                for path in event_paths.iter().cloned() {
                    let path = tendi_core::sessions::session_watch_source_path(&path);
                    if let Some(session_root) = advance_session_watcher(&runtime, &path) {
                        relevant = true;
                        relevant_paths.push(path.clone());
                        pending.extend(tendi_core::sessions::recent_session_paths_in_root(
                            &session_root,
                            None,
                        ));
                    }
                    if tendi_core::sessions::is_session_candidate_path(&path) || !path.exists() {
                        relevant = true;
                        relevant_paths.push(path.clone());
                        pending.insert(path.clone());
                    }
                    if tendi_core::sessions::is_session_candidate_path(&path) {
                        if path.is_file() {
                            pending_live_previews.insert(path);
                            if live_preview_since.is_none() {
                                live_preview_since = Some(Instant::now());
                            }
                        } else {
                            pending_live_previews.remove(&path);
                        }
                    }
                }
                if relevant {
                    runtime.watch_revision.fetch_add(1, Ordering::AcqRel);
                    tendi_core::logging::global().info(
                        "session watcher event queued",
                        json!({
                            "eventPathCount": event_paths.len(),
                            "relevantPathCount": relevant_paths.len(),
                            "pendingPathCount": pending.len(),
                            "pendingLivePreviewCount": pending_live_previews.len(),
                            "paths": relevant_paths,
                        }),
                    );
                }
                if !pending.is_empty() && pending_since.is_none() {
                    pending_since = Some(Instant::now());
                }
            }
            Ok(Err(error)) => {
                let generation = runtime.generation.load(Ordering::SeqCst);
                let message = error.to_string();
                tendi_core::logging::global().error(
                    "session watcher failed",
                    json!({
                        "generation": generation,
                        "phase": "watch",
                        "error": &message,
                    }),
                );
                daemon.emit_event(
                    SESSION_SCAN_EVENT,
                    runtime_event(
                        SESSION_SCAN_EVENT,
                        json!({
                            "generation": generation,
                            "phase": "watch",
                            "upserts": [],
                            "deleted": [],
                            "scanned": 0,
                            "complete": false,
                            "error": message,
                        }),
                    ),
                );
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if runtime.scan_running.load(Ordering::Acquire) {
            if !pending_live_previews.is_empty()
                && live_preview_since
                    .is_some_and(|started| started.elapsed() >= SESSION_WATCH_DEBOUNCE)
            {
                let paths = std::mem::take(&mut pending_live_previews)
                    .into_iter()
                    .collect::<Vec<_>>();
                live_preview_since = None;
                emit_live_session_watch_previews(&daemon, &paths);
            }
            continue;
        }
        if pending.is_empty()
            || !pending_since.is_some_and(|started| started.elapsed() >= SESSION_WATCH_DEBOUNCE)
        {
            continue;
        }
        let paths = std::mem::take(&mut pending).into_iter().collect::<Vec<_>>();
        pending_live_previews.clear();
        live_preview_since = None;
        pending_since = None;
        tendi_core::logging::global().info(
            "session watcher dispatching batch",
            json!({
                "pathCount": paths.len(),
                "generation": runtime.generation.load(Ordering::SeqCst),
                "paths": &paths,
            }),
        );
        let operation_id = tendi_core::OperationId::new(format!(
            "session-watch-dispatch-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let daemon_for_job = daemon.clone();
        let paths_for_job = paths.clone();
        if let Ok(operation_id) = operation_id {
            if daemon
                .state
                .session_operations
                .submit(operation_id, move || {
                    process_session_watch_paths(&daemon_for_job, &paths_for_job)
                })
                .is_err()
            {
                pending.extend(paths.iter().cloned());
                pending_since.get_or_insert_with(Instant::now);
                tendi_core::logging::global().warn(
                    "session watcher operation queue is full",
                    json!({ "paths": paths }),
                );
            }
        } else {
            pending.extend(paths.iter().cloned());
            pending_since.get_or_insert_with(Instant::now);
        }
    }
}

fn take_due_session_watch_retries(runtime: &SessionRuntime) -> Option<Vec<PathBuf>> {
    let mut retry = runtime.retry.lock().ok()?;
    let Some(retry_at) = retry.retry_at else {
        return None;
    };
    if retry_at > Instant::now() {
        return None;
    }
    retry.retry_at = None;
    Some(std::mem::take(&mut retry.paths).into_iter().collect())
}

fn schedule_session_watch_retry(runtime: &SessionRuntime, paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let Ok(mut retry) = runtime.retry.lock() else {
        tendi_core::logging::global().error(
            "session watcher retry state is unavailable",
            json!({ "paths": paths }),
        );
        return;
    };
    retry.paths.extend(paths.iter().cloned());
    let retry_at = Instant::now() + retry.delay;
    retry.retry_at = Some(
        retry
            .retry_at
            .map_or(retry_at, |current| current.min(retry_at)),
    );
    retry.delay = std::cmp::min(
        retry
            .delay
            .checked_mul(2)
            .unwrap_or(SESSION_WATCH_RETRY_MAX),
        SESSION_WATCH_RETRY_MAX,
    );
}

fn complete_session_watch_paths(runtime: &SessionRuntime, paths: &[PathBuf]) {
    let Ok(mut retry) = runtime.retry.lock() else {
        return;
    };
    for path in paths {
        retry.paths.remove(path);
    }
    if retry.paths.is_empty() {
        retry.retry_at = None;
        retry.delay = SESSION_WATCH_RETRY_INITIAL;
    }
}

fn emit_live_session_watch_previews(daemon: &Daemon, paths: &[PathBuf]) {
    let scope_key = match daemon_scope_key(daemon) {
        Ok(scope_key) => scope_key,
        Err(error) => {
            tendi_core::logging::global().debug(
                "live session preview skipped",
                json!({ "phase": "watch", "reason": "scope", "error": error.message }),
            );
            return;
        }
    };
    let store = match daemon.open_store() {
        Ok(store) => store,
        Err(error) => {
            tendi_core::logging::global().debug(
                "live session preview skipped",
                json!({ "phase": "watch", "reason": "store", "error": error.to_string() }),
            );
            return;
        }
    };
    let cache = match store.session_scan_cache_for_scope(&scope_key) {
        Ok(cache) => cache,
        Err(error) => {
            tendi_core::logging::global().debug(
                "live session preview skipped",
                json!({ "phase": "watch", "reason": "cache", "error": error.to_string() }),
            );
            return;
        }
    };
    let sessions = live_session_watch_previews(paths, &cache);
    if sessions.is_empty() {
        return;
    }
    daemon.emit_event(
        SESSION_SCAN_EVENT,
        runtime_event(
            SESSION_SCAN_EVENT,
            json!({
                "generation": daemon.state.session_runtime.generation.load(Ordering::SeqCst),
                "phase": "watch",
                "upserts": sessions,
                "deleted": [],
                "scanned": paths.len(),
                "complete": true,
                "error": Value::Null,
            }),
        ),
    );
}

fn live_session_watch_previews(
    paths: &[PathBuf],
    cache: &tendi_core::sessions::SessionScanCache,
) -> Vec<tendi_core::SessionRecord> {
    let paths = paths
        .iter()
        .filter(|path| path.is_file() && tendi_core::sessions::is_session_candidate_path(path))
        .cloned()
        .collect::<Vec<_>>();
    tendi_core::sessions::scan_session_paths(&paths, cache).sessions
}

fn process_session_watch_paths(daemon: &Daemon, paths: &[PathBuf]) {
    let runtime = &daemon.state.session_runtime;
    tendi_core::logging::global().info(
        "session watcher update started",
        json!({
            "pathCount": paths.len(),
            "generation": runtime.generation.load(Ordering::SeqCst),
            "paths": paths,
        }),
    );
    let scope_key = match daemon_scope_key(daemon) {
        Ok(scope_key) => scope_key,
        Err(error) => {
            tendi_core::logging::global().error(
                "session watcher scope resolution failed",
                json!({ "error": &error.message }),
            );
            schedule_session_watch_retry(runtime, paths);
            return;
        }
    };
    let result = process_session_watch_paths_once(daemon, paths, &scope_key);

    match result {
        Ok((upserts, deleted, analytics_sessions, base_revision, revision, operation_id))
            if !upserts.is_empty() || !deleted.is_empty() || !analytics_sessions.is_empty() =>
        {
            complete_session_watch_paths(runtime, paths);
            let has_session_delta = !upserts.is_empty() || !deleted.is_empty();
            let payload = json!({
                "generation": daemon.state.session_runtime.generation.load(Ordering::SeqCst),
                "phase": "watch",
                "upserts": upserts,
                "deleted": deleted,
                "scanned": paths.len(),
                "complete": true,
                "error": Value::Null,
            });
            if has_session_delta && base_revision != revision {
                daemon.emit_revisioned_event(
                    SESSION_SCAN_EVENT,
                    &scope_key,
                    "sessions",
                    &operation_id,
                    base_revision,
                    revision,
                    None,
                    runtime_event(SESSION_SCAN_EVENT, payload),
                );
            } else {
                daemon.emit_event(
                    SESSION_SCAN_EVENT,
                    runtime_event(SESSION_SCAN_EVENT, payload),
                );
            }
            let _ = daemon
                .state
                .session_runtime
                .analytics_tx
                .send(AnalyticsRefreshJob {
                    phase: "watch",
                    scope_key: scope_key.clone(),
                    sessions: analytics_sessions,
                });
        }
        Ok((upserts, deleted, _analytics_sessions, base_revision, revision, operation_id)) => {
            complete_session_watch_paths(runtime, paths);
            tendi_core::logging::global().info(
                "session watcher update completed without session delta",
                json!({
                    "pathCount": paths.len(),
                    "upsertCount": upserts.len(),
                    "deletedCount": deleted.len(),
                    "baseRevision": base_revision,
                    "revision": revision,
                    "operationId": &operation_id,
                }),
            );
        }
        Err(error) => {
            daemon.recover_storage_error(&error);
            schedule_session_watch_retry(runtime, paths);
            tendi_core::logging::global().error(
                "session watcher update failed",
                json!({
                    "generation": daemon.state.session_runtime.generation.load(Ordering::SeqCst),
                    "phase": "watch",
                    "paths": paths,
                    "code": &error.code,
                    "error": &error.message,
                }),
            );
            daemon.emit_event(
                SESSION_SCAN_EVENT,
                runtime_event(SESSION_SCAN_EVENT, json!({
                    "generation": daemon.state.session_runtime.generation.load(Ordering::SeqCst),
                    "phase": "watch",
                    "upserts": [],
                    "deleted": [],
                    "scanned": paths.len(),
                    "complete": true,
                    "error": error.message,
                })),
            );
        }
    }
}

fn process_session_watch_paths_once(
    daemon: &Daemon,
    paths: &[PathBuf],
    scope_key: &tendi_core::ScopeKey,
) -> Result<
    (
        Vec<tendi_core::SessionRecord>,
        Vec<tendi_core::sessions::SessionIdentity>,
        Vec<tendi_core::SessionRecord>,
        tendi_core::Revision,
        tendi_core::Revision,
        tendi_core::OperationId,
    ),
    DaemonError,
> {
    let store = daemon.open_store().map_err(core_error)?;
    let operation_id = tendi_core::OperationId::new(format!(
        "session-watch-{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        paths.len()
    ))
    .map_err(|error| core_error(anyhow::anyhow!(error)))?;
    let base_revision = store
        .projection_head(scope_key, "sessions")
        .map_err(core_error)?
        .map(|head| head.revision)
        .unwrap_or(tendi_core::Revision::ZERO);
    let cache = store
        .session_scan_cache_for_scope(scope_key)
        .map_err(core_error)?;
    let existing_paths = paths
        .iter()
        .filter(|path| path.is_file())
        .cloned()
        .collect::<Vec<_>>();
    let deleted_paths = paths
        .iter()
        .filter(|path| !path.exists())
        .cloned()
        .collect::<Vec<_>>();
    tendi_core::logging::global().info(
        "session watcher scan inputs resolved",
        json!({
            "pathCount": paths.len(),
            "existingPathCount": existing_paths.len(),
            "deletedPathCount": deleted_paths.len(),
            "existingPaths": &existing_paths,
            "deletedPaths": &deleted_paths,
        }),
    );
    let report = tendi_core::sessions::scan_session_paths(&existing_paths, &cache);
    if !report.warnings.is_empty() {
        return Err(core_error(anyhow::anyhow!(report.warnings.join("; "))));
    }
    tendi_core::logging::global().info(
        "session watcher scan completed",
        json!({
            "pathCount": paths.len(),
            "sessionCount": report.sessions.len(),
            "warningCount": report.warnings.len(),
            "warnings": &report.warnings,
            "sessions": report
                .sessions
                .iter()
                .map(session_watch_log_summary)
                .collect::<Vec<_>>(),
        }),
    );
    let analytics_sessions = report.sessions.clone();
    let empty_paths = existing_paths
        .iter()
        .filter(|path| tendi_core::sessions::is_session_candidate_path(path))
        .filter(|path| !report.sessions.iter().any(|session| session.path == **path))
        .cloned()
        .collect::<Vec<_>>();
    let mut removed_paths = deleted_paths;
    removed_paths.extend(empty_paths);
    let (upserts, deleted) = store
        .apply_session_changes_for_scope(scope_key, &report.sessions, &removed_paths)
        .map_err(core_error)?;
    let revision = store
        .projection_head(scope_key, "sessions")
        .map_err(core_error)?
        .map(|head| head.revision)
        .unwrap_or(base_revision);
    tendi_core::logging::global().info(
        "session watcher projection applied",
        json!({
            "inputSessionCount": report.sessions.len(),
            "upsertCount": upserts.len(),
            "deletedCount": deleted.len(),
            "removedPathCount": removed_paths.len(),
            "baseRevision": base_revision,
            "revision": revision,
            "operationId": &operation_id,
            "upserts": upserts
                .iter()
                .map(session_watch_log_summary)
                .collect::<Vec<_>>(),
        }),
    );
    Ok((
        upserts,
        deleted,
        analytics_sessions,
        base_revision,
        revision,
        operation_id,
    ))
}

fn session_watch_log_summary(session: &tendi_core::SessionRecord) -> Value {
    json!({
        "id": session.id,
        "agent": session.agent.label(),
        "path": session.path,
        "messageCount": session.message_count,
        "userLastPresent": session.last_user_message.as_ref().is_some_and(|message| !message.is_empty()),
        "assistantLastPresent": session.last_assistant_message.as_ref().is_some_and(|message| !message.is_empty()),
        "updatedAt": session.updated_at,
    })
}

fn advance_session_watcher(runtime: &Arc<SessionRuntime>, event_path: &Path) -> Option<PathBuf> {
    let mut state = runtime.watcher.lock().ok()?;
    let expansion =
        tendi_core::sessions::session_watch_expansion(&state.dynamic_roots, event_path)?;
    let run_dir = expansion.run_dir;
    if !run_dir.is_dir() {
        return None;
    }
    let agent_home = expansion.agent_home;
    let session_root = expansion.session_root;
    if session_root.is_dir() {
        let newly_watched = watch_session_path(&mut state, &session_root, true);
        unwatch_session_path(&mut state, &run_dir);
        unwatch_session_path(&mut state, &agent_home);
        return newly_watched.then_some(session_root);
    }
    if agent_home.is_dir() {
        watch_session_path(&mut state, &agent_home, false);
        unwatch_session_path(&mut state, &run_dir);
    } else {
        watch_session_path(&mut state, &run_dir, false);
    }
    None
}

fn watch_session_path(state: &mut SessionWatcherState, path: &Path, recursive: bool) -> bool {
    if state.watched_paths.contains(path) {
        return false;
    }
    let Some(watcher) = state.watcher.as_mut() else {
        return false;
    };
    let mode = if recursive {
        RecursiveMode::Recursive
    } else {
        RecursiveMode::NonRecursive
    };
    if watcher.watch(path, mode).is_err() {
        return false;
    }
    state.watched_paths.insert(path.to_path_buf());
    true
}

fn unwatch_session_path(state: &mut SessionWatcherState, path: &Path) {
    if !state.watched_paths.remove(path) {
        return;
    }
    if let Some(watcher) = state.watcher.as_mut() {
        let _ = watcher.unwatch(path);
    }
}

fn refresh_session_analytics_serialized_with_revision(
    daemon: &Daemon,
    phase: &'static str,
    scope_key: &tendi_core::ScopeKey,
    sessions: &[tendi_core::SessionRecord],
) -> Result<(tendi_core::analytics::AnalyticsRefreshReport, u64), DaemonError> {
    let initial = tendi_core::analytics::AnalyticsRefreshProgress {
        total: sessions.len(),
        ..Default::default()
    };
    daemon.emit_event(
        ANALYTICS_PROGRESS_EVENT,
        runtime_event(
            ANALYTICS_PROGRESS_EVENT,
            json!({
                "phase": phase,
                "completed": initial.completed,
                "total": initial.total,
                "running": true,
                "error": Value::Null,
            }),
        ),
    );
    let last_progress = Arc::new(Mutex::new(initial));
    let progress_state = Arc::clone(&last_progress);
    let daemon_for_job = daemon.clone();
    let scope_key = scope_key.clone();
    let sessions = sessions.to_vec();
    let operation_id = tendi_core::OperationId::new(format!(
        "analytics-{}-{}",
        phase,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ))
    .map_err(|error| core_error(anyhow::anyhow!(error)))?;
    let result = match daemon
        .state
        .analytics_operations
        .execute(operation_id, move || {
            let store = daemon_for_job.open_store()?;
            let mut last_published_at = None;
            let mut last_published_parsed = 0;
            let report = store.refresh_session_analytics_for_scope_with_progress(
                &scope_key,
                &sessions,
                |progress| {
                    if let Ok(mut current) = progress_state.lock() {
                        *current = progress;
                    }
                    daemon_for_job.emit_event(
                        ANALYTICS_PROGRESS_EVENT,
                        runtime_event(
                            ANALYTICS_PROGRESS_EVENT,
                            json!({
                                "phase": phase,
                                "completed": progress.completed,
                                "total": progress.total,
                                "running": progress.completed < progress.total,
                                "error": Value::Null,
                            }),
                        ),
                    );
                    if progress.completed < progress.total
                        && progress.parsed > last_published_parsed
                        && last_published_at.is_none_or(|at: Instant| {
                            at.elapsed() >= ANALYTICS_PARTIAL_REVISION_INTERVAL
                        })
                    {
                        match store.analytics_revision_for_scope(&scope_key) {
                            Ok(revision) => {
                                daemon_for_job.emit_event(
                                    ANALYTICS_REVISION_EVENT,
                                    runtime_event(
                                        ANALYTICS_REVISION_EVENT,
                                        json!({ "scopeKey": scope_key, "revision": revision }),
                                    ),
                                );
                                last_published_at = Some(Instant::now());
                                last_published_parsed = progress.parsed;
                            }
                            Err(error) => tendi_core::logging::global().warn(
                                "analytics partial revision read failed",
                                json!({ "error": format!("{error:#}") }),
                            ),
                        }
                    }
                },
            )?;
            let revision = store.analytics_revision_for_scope(&scope_key)?;
            Ok((report, revision))
        }) {
        Ok(result) => result.map_err(core_error),
        Err(error) => Err(internal_error(format!(
            "analytics operation could not be queued: {error:?}"
        ))),
    };
    match result {
        Ok((report, revision)) => {
            let final_progress = last_progress
                .lock()
                .map(|progress| *progress)
                .unwrap_or(initial);
            daemon.emit_event(
                ANALYTICS_PROGRESS_EVENT,
                runtime_event(
                    ANALYTICS_PROGRESS_EVENT,
                    json!({
                        "phase": phase,
                        "completed": final_progress.total,
                        "total": final_progress.total,
                        "running": false,
                        "error": Value::Null,
                    }),
                ),
            );
            Ok((report, revision))
        }
        Err(error) => {
            daemon.recover_storage_error(&error);
            let message = error.message.clone();
            let last_progress = last_progress
                .lock()
                .map(|progress| *progress)
                .unwrap_or(initial);
            daemon.emit_event(
                ANALYTICS_PROGRESS_EVENT,
                runtime_event(
                    ANALYTICS_PROGRESS_EVENT,
                    json!({
                        "phase": phase,
                        "completed": last_progress.completed,
                        "total": last_progress.total,
                        "running": false,
                        "error": message,
                    }),
                ),
            );
            Err(core_error(message))
        }
    }
}

#[cfg(test)]
fn refresh_session_analytics_serialized(
    daemon: &Daemon,
    phase: &'static str,
    scope_key: &tendi_core::ScopeKey,
    sessions: &[tendi_core::SessionRecord],
) -> Result<tendi_core::analytics::AnalyticsRefreshReport, DaemonError> {
    refresh_session_analytics_serialized_with_revision(daemon, phase, scope_key, sessions)
        .map(|(report, _revision)| report)
}

/// Derived search work has its own lifecycle: a metadata commit never waits
/// for transcript parsing. Persisted dirty scopes survive queue saturation,
/// process restarts and failures; this worker also repairs them on startup.
fn session_search_loop(daemon: Daemon) {
    let mut retry_delay = DATABASE_RECOVERY_RETRY_INITIAL;
    let mut next_maintenance_at = Instant::now();
    let mut store = None;
    while !daemon.is_shutting_down() && !daemon.is_storage_degraded() {
        let result = (|| -> anyhow::Result<()> {
            if store.is_none() {
                store = Some(daemon.open_store()?);
            }
            let store = store.as_ref().expect("session search store was opened");
            let active_scope =
                daemon_scope_key(&daemon).map_err(|error| anyhow::anyhow!(error.message))?;
            let mut pending_search = false;
            // Other workspaces belong to their own daemon/CLI lifecycle. An
            // unsolicited event must not establish another workspace's UI scope.
            for scope_key in store
                .pending_session_search_scopes()?
                .into_iter()
                .filter(|scope| scope == &active_scope)
            {
                if daemon.is_shutting_down() {
                    break;
                }
                let (publications, warnings, pending) = match store
                    .refresh_pending_session_search_for_scope_until(&scope_key, || {
                        daemon.is_shutting_down()
                    }) {
                    Ok(report) => report,
                    Err(error) => {
                        if tendi_core::storage::is_database_recovery_error(&error) {
                            return Err(error);
                        }
                        tendi_core::logging::global().warn(
                            "session search scope deferred",
                            json!({"scopeKey": scope_key, "error": format!("{error:#}")}),
                        );
                        continue;
                    }
                };
                pending_search |= pending;
                for warning in warnings {
                    tendi_core::logging::global().warn(
                        "session search refresh deferred",
                        json!({"scopeKey": scope_key, "error": warning}),
                    );
                }
                for publication in publications {
                    record_session_search_publication(
                        &scope_key,
                        publication.session.id.as_str(),
                        publication.base_revision,
                        publication.revision,
                    );
                }
            }
            // The search worker remains responsive to durable pending work,
            // while FTS maintenance is admitted only at a low-frequency
            // boundary after that work has had priority.
            if !pending_search && Instant::now() >= next_maintenance_at {
                next_maintenance_at = Instant::now() + SESSION_SEARCH_MAINTENANCE_INTERVAL;
                match store.optimize_session_search_fts_if_due() {
                    Ok(true) => tendi_core::logging::global().info(
                        "session search FTS optimized",
                        json!({"scopeKey": active_scope}),
                    ),
                    Ok(false) => {}
                    Err(error)
                        if matches!(
                            tendi_core::storage::database_error_kind(&error),
                            Some(
                                tendi_core::storage::DatabaseErrorKind::Busy
                                    | tendi_core::storage::DatabaseErrorKind::Locked
                            )
                        ) =>
                    {
                        tendi_core::logging::global().debug(
                            "session search FTS maintenance deferred",
                            json!({"scopeKey": active_scope, "error": format!("{error:#}")}),
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => retry_delay = DATABASE_RECOVERY_RETRY_INITIAL,
            Err(error) => {
                store = None;
                if tendi_core::storage::is_database_recovery_error(&error) {
                    daemon.recover_storage_cause(&error);
                } else {
                    tendi_core::logging::global().warn(
                        "session search worker deferred",
                        json!({"error": format!("{error:#}")}),
                    );
                }
                retry_delay =
                    std::cmp::min(retry_delay.saturating_mul(2), DATABASE_RECOVERY_RETRY_MAX);
            }
        }
        // A failed transcript is retried later, never in a tight writer loop.
        sleep_worker_retry(&daemon, retry_delay);
    }
}

/// A search index commit has no legal runtime event of its own today. Keep its
/// publication receipt observable in diagnostics with an explicit domain, but
/// do not route it through `sessions://scan`, whose payload means canonical
/// session metadata changed.
fn record_session_search_publication(
    scope_key: &tendi_core::ScopeKey,
    session_id: &str,
    base_revision: tendi_core::Revision,
    revision: tendi_core::Revision,
) {
    tendi_core::logging::global().debug(
        "session search index publication committed",
        json!({
            "domain": tendi_core::storage::SessionSearchPublication::DOMAIN,
            "scopeKey": scope_key,
            "sessionId": session_id,
            "baseRevision": base_revision,
            "revision": revision,
        }),
    );
}

#[cfg(test)]
#[path = "session_search_lifecycle_tests.rs"]
mod session_search_lifecycle_tests;

fn sleep_worker_retry(daemon: &Daemon, delay: Duration) {
    let deadline = Instant::now() + delay;
    while !daemon.is_shutting_down() && !daemon.is_storage_degraded() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        thread::sleep(remaining.min(Duration::from_millis(100)));
    }
}

fn session_analytics_loop(daemon: Daemon, receiver: Receiver<AnalyticsRefreshJob>) {
    loop {
        if daemon.is_shutting_down() || daemon.is_storage_degraded() {
            break;
        }
        let received = match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(job) => Some(job),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut phase = "backfill";
        let mut refresh_requested = false;
        let mut pending =
            BTreeMap::<String, (tendi_core::ScopeKey, tendi_core::SessionRecord)>::new();
        for job in received.into_iter().chain(receiver.try_iter()) {
            phase = job.phase;
            refresh_requested = true;
            for session in job.sessions {
                let key = format!(
                    "{}\0{:?}\0{}\0{}",
                    job.scope_key,
                    session.agent,
                    session.id,
                    session.path.display()
                );
                pending.insert(key, (job.scope_key.clone(), session));
            }
        }
        if refresh_requested {
            let mut by_scope =
                BTreeMap::<tendi_core::ScopeKey, Vec<tendi_core::SessionRecord>>::new();
            for (_key, (scope_key, session)) in pending {
                by_scope.entry(scope_key).or_default().push(session);
            }
            for (scope_key, sessions) in by_scope {
                let mut sessions = sessions;
                sessions.sort_by(|left, right| {
                    tendi_core::compare_timestamps(
                        right.updated_at.as_deref(),
                        left.updated_at.as_deref(),
                    )
                    .then_with(|| left.agent.label().cmp(right.agent.label()))
                    .then_with(|| left.id.cmp(&right.id))
                    .then_with(|| left.path.cmp(&right.path))
                });
                match refresh_session_analytics_serialized_with_revision(
                    &daemon, phase, &scope_key, &sessions,
                ) {
                    Ok((_report, revision)) => daemon.emit_event(
                        ANALYTICS_REVISION_EVENT,
                        runtime_event(
                            ANALYTICS_REVISION_EVENT,
                            json!({
                                "scopeKey": scope_key,
                                "revision": revision
                            }),
                        ),
                    ),
                    Err(error) => {
                        daemon.recover_storage_error(&error);
                        if daemon.is_storage_degraded() {
                            break;
                        }
                    }
                }
            }
        }
    }
}

fn skills_matching_ids(
    skills: &[tendi_core::skills::SkillRecord],
    ids: &[String],
) -> Vec<tendi_core::skills::SkillRecord> {
    skills
        .iter()
        .filter(|skill| {
            ids.iter()
                .any(|id| tendi_core::skills::skill_matches_id(skill, id))
        })
        .cloned()
        .collect()
}

fn skills_matching_paths(
    skills: &[tendi_core::skills::SkillRecord],
    paths: &[PathBuf],
) -> Vec<tendi_core::skills::SkillRecord> {
    skills
        .iter()
        .filter(|skill| {
            skill.paths.iter().any(|skill_path| {
                paths.iter().any(|path| {
                    skill_path.path == *path
                        || skill_path.path.canonicalize().ok().as_ref()
                            == path.canonicalize().ok().as_ref()
                })
            })
        })
        .cloned()
        .collect()
}

fn skills_matching_ids_or_paths(
    skills: &[tendi_core::skills::SkillRecord],
    ids: &[String],
    paths: &[PathBuf],
) -> Vec<tendi_core::skills::SkillRecord> {
    let mut matched = skills_matching_ids(skills, ids);
    let existing = matched
        .iter()
        .map(|skill| skill.id.clone())
        .collect::<BTreeSet<_>>();
    matched.extend(
        skills_matching_paths(skills, paths)
            .into_iter()
            .filter(|skill| !existing.contains(&skill.id)),
    );
    matched
}

fn valid_json_rpc_id(value: &Value) -> bool {
    value.is_null() || value.is_string() || value.as_i64().is_some() || value.as_u64().is_some()
}

fn rpc_error_code(kind: &str) -> i32 {
    runtime_schema::error_code(kind)
}

fn rpc_error_response(
    id: Value,
    code: i32,
    kind: &str,
    message: &str,
    details: Option<Value>,
) -> Value {
    serde_json::to_value(runtime_schema::JsonRpcResponse {
        jsonrpc: "2.0".to_string(),
        id,
        result: None,
        error: Some(runtime_schema::JsonRpcError {
            code,
            message: message.to_string(),
            data: Some(runtime_schema::JsonRpcErrorData {
                kind: kind.to_string(),
                details,
            }),
        }),
    })
    .expect("JSON-RPC error serializes")
}

fn distribution_targets(
    request: &runtime_schema::SkillsDistributeRequest,
) -> Result<Vec<tendi_core::SkillTarget>, DaemonError> {
    if let Some(values) = request.targets.as_ref() {
        if values.is_empty() {
            return Err(invalid_argument("targets must not be empty"));
        }
        request_text_items(values, "targets")?;
        return values
            .iter()
            .map(|value| value.parse::<tendi_core::SkillTarget>().map_err(core_error))
            .collect();
    }
    let target = request
        .target
        .as_deref()
        .ok_or_else(|| invalid_argument("missing argument: target or targets"))?;
    required_request_text(target, "target")?;
    Ok(vec![
        target
            .parse::<tendi_core::SkillTarget>()
            .map_err(core_error)?,
    ])
}

fn backup_contents_from_request(
    contents: runtime_schema::BackupContents,
) -> tendi_core::skill_backup::BackupContents {
    fn selection(
        value: runtime_schema::BackupCategorySelection,
    ) -> tendi_core::skill_backup::BackupCategorySelection {
        tendi_core::skill_backup::BackupCategorySelection {
            enabled: value.enabled,
            excluded: value.excluded,
        }
    }

    tendi_core::skill_backup::BackupContents {
        skills: selection(contents.skills),
        mcp: selection(contents.mcp),
        rules: selection(contents.rules),
        hooks: selection(contents.hooks),
    }
}

fn skills_runtime_value(skills: &[tendi_core::skills::SkillRecord]) -> Result<Value, DaemonError> {
    let mut value = serde_json::to_value(skills).map_err(internal_error)?;
    let records = value
        .as_array_mut()
        .ok_or_else(|| internal_error("skill records must serialize as an array"))?;
    for (record, skill) in records.iter_mut().zip(skills) {
        let Some(paths) = record.get_mut("paths").and_then(Value::as_array_mut) else {
            continue;
        };
        for (path_value, path) in paths.iter_mut().zip(&skill.paths) {
            let object = path_value
                .as_object_mut()
                .ok_or_else(|| internal_error("skill location must serialize as an object"))?;
            object.insert(
                "locationId".to_string(),
                json!(tendi_core::skills::skill_location_id(path)),
            );
        }
    }
    Ok(value)
}

fn hook_record_runtime_value(hook: &tendi_core::hooks::HookRecord) -> Result<Value, DaemonError> {
    let mut value = serde_json::to_value(hook).map_err(internal_error)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| internal_error("hook record must serialize as an object"))?;
    object.insert(
        "id".to_string(),
        json!(tendi_core::hooks::hook_record_id(hook)),
    );
    Ok(value)
}

fn hook_records_runtime_value(
    hooks: &[tendi_core::hooks::HookRecord],
) -> Result<Value, DaemonError> {
    hooks
        .iter()
        .map(hook_record_runtime_value)
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn hook_mutation_delta_value(
    scan: &tendi_core::hooks::HookScan,
    paths: &[PathBuf],
    deleted: Vec<tendi_core::hooks::HookRecord>,
) -> Result<Value, DaemonError> {
    let path_set = paths.iter().collect::<std::collections::HashSet<_>>();
    let updated = scan
        .hooks
        .iter()
        .filter(|hook| path_set.contains(&hook.path))
        .map(hook_record_runtime_value)
        .collect::<Result<Vec<_>, _>>()?;
    let deleted = deleted
        .iter()
        .map(hook_record_runtime_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "updated": updated, "deleted": deleted }))
}

fn parse_agent(value: &str) -> Result<tendi_core::AgentKind, DaemonError> {
    tendi_core::parse_agent(value).map_err(core_error)
}

fn rule_by_resolved_path<'a>(
    scan: &'a tendi_core::rules::RuleScan,
    path: &Path,
) -> Result<&'a tendi_core::rules::RuleRecord, DaemonError> {
    scan.rules
        .iter()
        .find(|rule| rule.resolved_path == path)
        .ok_or_else(|| conflict_error(format!("rule {} is no longer available", path.display())))
}

fn required_request_text(value: &str, name: &str) -> Result<(), DaemonError> {
    if value.trim().is_empty() {
        return Err(invalid_argument(format!(
            "missing or empty argument: {name}"
        )));
    }
    Ok(())
}

fn required_request_texts(values: &[String], name: &str) -> Result<(), DaemonError> {
    if values.is_empty() {
        return Err(invalid_argument(format!("{name} must not be empty")));
    }
    if values.iter().any(|value| value.trim().is_empty()) {
        return Err(invalid_argument(format!(
            "argument values must be non-empty strings: {name}"
        )));
    }
    Ok(())
}

fn request_text_items(values: &[String], name: &str) -> Result<(), DaemonError> {
    if values.iter().any(|value| value.trim().is_empty()) {
        return Err(invalid_argument(format!(
            "argument values must be non-empty strings: {name}"
        )));
    }
    Ok(())
}

fn optional_request_text(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.trim().is_empty())
}

fn agent_kind_from_request(value: runtime_schema::AgentKind) -> tendi_core::AgentKind {
    match value {
        runtime_schema::AgentKind::Codex => tendi_core::AgentKind::Codex,
        runtime_schema::AgentKind::Cursor => tendi_core::AgentKind::Cursor,
        runtime_schema::AgentKind::Claude => tendi_core::AgentKind::Claude,
        runtime_schema::AgentKind::Antigravity => tendi_core::AgentKind::Antigravity,
        runtime_schema::AgentKind::Shared => tendi_core::AgentKind::Shared,
        runtime_schema::AgentKind::Unknown => tendi_core::AgentKind::Unknown,
    }
}

fn runtime_agent_kind(value: tendi_core::AgentKind) -> runtime_schema::AgentKind {
    match value {
        tendi_core::AgentKind::Codex => runtime_schema::AgentKind::Codex,
        tendi_core::AgentKind::Cursor => runtime_schema::AgentKind::Cursor,
        tendi_core::AgentKind::Claude => runtime_schema::AgentKind::Claude,
        tendi_core::AgentKind::Antigravity => runtime_schema::AgentKind::Antigravity,
        tendi_core::AgentKind::Shared => runtime_schema::AgentKind::Shared,
        tendi_core::AgentKind::Unknown => runtime_schema::AgentKind::Unknown,
    }
}

fn session_record_runtime_value(
    session: tendi_core::SessionRecord,
) -> runtime_schema::SessionRecord {
    let mut record = runtime_schema::SessionRecord {
        id: session.id,
        agent: runtime_agent_kind(session.agent),
        title: session.title,
        project: session.project.map(|path| path.display().to_string()),
        repository: session.repository.map(|path| path.display().to_string()),
        repository_url: session.repository_url,
        logical_project_id: session.logical_project_id,
        logical_project_name: session.logical_project_name,
        path: session.path.display().to_string(),
        started_at: session.started_at,
        updated_at: session.updated_at,
        message_count: session.message_count.map(|value| value as u64),
        first_user_message: session.first_user_message,
        last_user_message: session.last_user_message,
        last_assistant_message: session.last_assistant_message,
        turn_count: session.turn_count.map(|value| value as u64),
        model: session.model,
        mode: session.mode,
        approval_mode: session.approval_mode,
        is_run_everything: session.is_run_everything,
        parent_session_id: session.parent_session_id,
        search_score: None,
        search_snippet: None,
        archived: session.archived,
        archive_supported: Some(session.archive_supported),
        resumable: Some(session.resumable),
        app_resume_supported: None,
        token_usage: session
            .token_usage
            .map(|usage| runtime_schema::SessionTokenUsage {
                input_tokens: usage.input_tokens,
                cached_input_tokens: usage.cached_input_tokens,
                output_tokens: usage.output_tokens,
                reasoning_output_tokens: usage.reasoning_output_tokens,
                total_tokens: usage.total_tokens,
            }),
    };
    enrich_session_resume_capabilities(&mut record);
    record
}

fn enrich_session_resume_capabilities(session: &mut runtime_schema::SessionRecord) {
    session.app_resume_supported = Some(tendi_core::session_app_resume_supported(
        agent_kind_from_request(session.agent),
        Path::new(&session.path),
    ));
}

fn session_list_sort_key(value: runtime_schema::SessionListSortKey) -> String {
    match value {
        runtime_schema::SessionListSortKey::Title => "title",
        runtime_schema::SessionListSortKey::Agent => "agent",
        runtime_schema::SessionListSortKey::Project => "project",
        runtime_schema::SessionListSortKey::StartedAt => "startedAt",
        runtime_schema::SessionListSortKey::UpdatedAt => "updatedAt",
        runtime_schema::SessionListSortKey::Messages => "messages",
        runtime_schema::SessionListSortKey::Turns => "turns",
        runtime_schema::SessionListSortKey::CacheRate => "cacheRate",
        runtime_schema::SessionListSortKey::SearchScore => "searchScore",
    }
    .to_string()
}

fn session_list_sort_direction(value: runtime_schema::SessionListSortDirection) -> String {
    match value {
        runtime_schema::SessionListSortDirection::Asc => "asc",
        runtime_schema::SessionListSortDirection::Desc => "desc",
    }
    .to_string()
}

fn session_archive_filter_from_request(
    value: Option<runtime_schema::SessionArchiveFilter>,
) -> tendi_core::storage::SessionArchiveFilter {
    match value.unwrap_or(runtime_schema::SessionArchiveFilter::Unarchived) {
        runtime_schema::SessionArchiveFilter::Unarchived => {
            tendi_core::storage::SessionArchiveFilter::Unarchived
        }
        runtime_schema::SessionArchiveFilter::Archived => {
            tendi_core::storage::SessionArchiveFilter::Archived
        }
        runtime_schema::SessionArchiveFilter::All => tendi_core::storage::SessionArchiveFilter::All,
    }
}

fn bundled_skill_agent(value: Option<runtime_schema::AgentKind>) -> tendi_core::AgentKind {
    value
        .map(agent_kind_from_request)
        .unwrap_or(tendi_core::AgentKind::Shared)
}

fn session_identity_from_request(
    value: runtime_schema::SessionIdentity,
) -> tendi_core::sessions::SessionIdentity {
    tendi_core::sessions::SessionIdentity {
        id: value.id,
        agent: agent_kind_from_request(value.agent),
        path: PathBuf::from(value.path),
    }
}

fn hook_for_id<'a>(
    hooks: &'a [tendi_core::hooks::HookRecord],
    id: &str,
) -> Result<&'a tendi_core::hooks::HookRecord, DaemonError> {
    hooks
        .iter()
        .find(|hook| tendi_core::hooks::hook_matches_id(hook, id))
        .ok_or_else(|| {
            conflict_error(
                "hook is not present in the current projection; refresh hooks before changing it",
            )
        })
}

fn hook_delete_request_for_record(
    hook: &tendi_core::hooks::HookRecord,
) -> tendi_core::hooks::HookDeleteRequest {
    tendi_core::hooks::HookDeleteRequest {
        agent: hook.agent,
        path: hook.path.clone(),
        expected_trust_hash: hook.trust_hash.clone(),
        event: hook.event.clone(),
        name: hook.name.clone(),
        matcher: hook.matcher.clone(),
        hook_type: hook.hook_type.clone(),
        command: hook.command.clone(),
        url: hook.url.clone(),
        prompt: hook.prompt.clone(),
        filter: hook.filter.clone(),
        status_message: hook.status_message.clone(),
    }
}

fn hook_set_enabled_request_for_record(
    hook: &tendi_core::hooks::HookRecord,
    enabled: bool,
) -> tendi_core::hooks::HookSetEnabledRequest {
    tendi_core::hooks::HookSetEnabledRequest {
        agent: hook.agent,
        path: hook.path.clone(),
        expected_trust_hash: hook.trust_hash.clone(),
        event: hook.event.clone(),
        name: hook.name.clone(),
        matcher: hook.matcher.clone(),
        hook_type: hook.hook_type.clone(),
        command: hook.command.clone(),
        url: hook.url.clone(),
        prompt: hook.prompt.clone(),
        filter: hook.filter.clone(),
        status_message: hook.status_message.clone(),
        enabled,
    }
}

fn hook_review_request_for_record(
    hook: &tendi_core::hooks::HookRecord,
) -> tendi_core::hooks::HookReviewRequest {
    tendi_core::hooks::HookReviewRequest {
        agent: hook.agent,
        path: hook.path.clone(),
        expected_trust_hash: hook.trust_hash.clone(),
        event: hook.event.clone(),
        name: hook.name.clone(),
        matcher: hook.matcher.clone(),
        hook_type: hook.hook_type.clone(),
        command: hook.command.clone(),
        url: hook.url.clone(),
        prompt: hook.prompt.clone(),
        filter: hook.filter.clone(),
        status_message: hook.status_message.clone(),
    }
}

fn mcp_server_for_id<'a>(
    servers: &'a [tendi_core::mcp::McpServerRecord],
    id: &str,
) -> Result<&'a tendi_core::mcp::McpServerRecord, DaemonError> {
    servers
        .iter()
        .find(|server| tendi_core::mcp::mcp_server_matches_id(server, id))
        .ok_or_else(|| conflict_error("MCP server is not present in the current projection; refresh MCP before changing it"))
}

fn mcp_records_runtime_value(
    servers: &[tendi_core::mcp::McpServerRecord],
) -> Result<Value, DaemonError> {
    servers
        .iter()
        .map(|server| {
            let mut value = serde_json::to_value(server).map_err(internal_error)?;
            let object = value
                .as_object_mut()
                .ok_or_else(|| internal_error("MCP server record must serialize as an object"))?;
            object.insert(
                "id".to_string(),
                json!(tendi_core::mcp::mcp_server_id(server)),
            );
            Ok(value)
        })
        .collect::<Result<Vec<_>, DaemonError>>()
        .map(Value::Array)
}

fn mcp_set_enabled_request_for_record(
    server: &tendi_core::mcp::McpServerRecord,
    enabled: bool,
) -> tendi_core::mcp::McpSetEnabledRequest {
    tendi_core::mcp::McpSetEnabledRequest {
        agent: server.agent,
        path: server.path.clone(),
        expected_trust_hash: server.trust_hash.clone(),
        name: server.name.clone(),
        enabled,
        server_path: server.server_path.clone(),
    }
}

fn mcp_probe_request_for_record(
    server: &tendi_core::mcp::McpServerRecord,
) -> tendi_core::mcp::McpProbeRequest {
    tendi_core::mcp::McpProbeRequest {
        agent: server.agent,
        path: server.path.clone(),
        expected_trust_hash: server.trust_hash.clone(),
        name: server.name.clone(),
        server_path: server.server_path.clone(),
    }
}

fn update_mcp_projection_for_probe(
    scan: &mut tendi_core::mcp::McpScan,
    updated: &tendi_core::mcp::McpServerRecord,
) -> Result<(), DaemonError> {
    let Some(server) = scan.servers.iter_mut().find(|server| {
        server.agent == updated.agent
            && server.name == updated.name
            && server.path == updated.path
            && server.server_path == updated.server_path
    }) else {
        return Err(conflict_error(
            "MCP server disappeared from the current projection while checking its connection",
        ));
    };
    *server = updated.clone();
    Ok(())
}

fn update_mcp_projection_for_toggle(
    scan: &mut tendi_core::mcp::McpScan,
    request: &tendi_core::mcp::McpSetEnabledRequest,
    trust_hash: String,
) -> Result<(), DaemonError> {
    let mut matched = false;
    for server in &mut scan.servers {
        if server.path == request.path {
            server.trust_hash = trust_hash.clone();
            server.probe_state = tendi_core::mcp::McpProbeState::Unknown;
            server.server_name = None;
            server.server_title = None;
            server.server_version = None;
            server.server_description = None;
            server.server_website_url = None;
            server.icons.clear();
            server.tools.clear();
        }
        if server.agent == request.agent
            && server.name == request.name
            && server.path == request.path
            && server.server_path == request.server_path
        {
            server.enabled = request.enabled;
            server.status =
                tendi_core::mcp::mcp_status_after_toggle(request.agent, request.enabled)
                    .to_string();
            matched = true;
        }
    }
    if !matched {
        return Err(conflict_error(
            "MCP server disappeared from the current projection while changing it",
        ));
    }
    Ok(())
}

fn skill_visibility_from_request(
    value: runtime_schema::SkillVisibility,
) -> tendi_core::SkillVisibility {
    match value {
        runtime_schema::SkillVisibility::Auto => tendi_core::SkillVisibility::Auto,
        runtime_schema::SkillVisibility::Manual => tendi_core::SkillVisibility::Manual,
        runtime_schema::SkillVisibility::Off => tendi_core::SkillVisibility::Off,
        runtime_schema::SkillVisibility::Mixed => tendi_core::SkillVisibility::Mixed,
    }
}

fn storage_recovery_failure_is_transient(reason: &str) -> bool {
    matches!(
        tendi_core::storage::database_error_kind_from_message(reason),
        Some(tendi_core::storage::DatabaseErrorKind::Io)
    )
}

fn invalid_argument(message: impl Into<String>) -> DaemonError {
    DaemonError::new("INVALID_ARGUMENT", message)
}

fn conflict_error(message: impl Into<String>) -> DaemonError {
    DaemonError::new("CONFLICT", message)
}

fn internal_error(message: impl std::fmt::Display) -> DaemonError {
    DaemonError::new("INTERNAL", message.to_string())
}

fn core_error(error: impl std::fmt::Display) -> DaemonError {
    let message = error.to_string();
    let database_kind = tendi_core::storage::database_error_kind_from_message(&message);
    let is_degraded = message.starts_with("database is degraded:");
    let code = if message.contains("refusing to overwrite changed")
        || message.contains("preview expired")
        || message.contains("selection changed")
        || message.contains("resource acquisition cannot expand")
    {
        "CONFLICT"
    } else if message.contains("path escapes")
        || message.contains("cannot be renamed")
        || message.contains("cannot be deleted")
    {
        "INVALID_PATH"
    } else if message.contains("not found") || message.contains("no skills matched") {
        "NOT_FOUND"
    } else {
        "CORE_ERROR"
    };
    if let Some(kind) = database_kind {
        DaemonError::with_data(
            code,
            message,
            json!({
                "category": "storage",
                "kind": kind.as_str(),
                "recovery": kind.requires_connection_recovery(),
            }),
        )
    } else if is_degraded {
        DaemonError::with_data(
            code,
            message,
            json!({
                "category": "storage",
                "state": "degraded",
                "recovery": false,
            }),
        )
    } else {
        DaemonError::new(code, message)
    }
}

pub fn run_http(
    daemon: Daemon,
    listener: TcpListener,
    token: Option<String>,
) -> std::io::Result<()> {
    listener.set_nonblocking(true)?;
    let mut connections = Vec::new();
    let result = loop {
        if daemon.is_shutting_down() {
            break Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let daemon = daemon.clone();
                let token = token.clone();
                connections.push(thread::spawn(move || {
                    let _ = handle_connection(stream, &daemon, token.as_deref());
                }));
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => break Err(error),
        }
    };
    for connection in connections {
        let _ = connection.join();
    }
    result
}

fn handle_connection(
    mut stream: TcpStream,
    daemon: &Daemon,
    token: Option<&str>,
) -> std::io::Result<()> {
    // The listener is nonblocking so accept can poll for shutdown. Accepted
    // sockets must block while write_all drains large RPC responses.
    stream.set_nonblocking(false)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut headers = std::collections::BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line == "\n" || line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if method == "OPTIONS" {
        return write_http(&mut stream, 204, "{}");
    }
    if method == "GET" && path == "/health" {
        return write_http(
            &mut stream,
            200,
            &serde_json::to_string(&json!({
                "ok": true,
                "cwd": daemon.cwd(),
                "protocolVersion": runtime_schema::PROTOCOL_VERSION,
                "schemaVersion": runtime_schema::SCHEMA_VERSION,
                "contractFingerprint": runtime_schema::RUNTIME_CONTRACT_FINGERPRINT,
            }))
            .expect("health serializes"),
        );
    }
    let is_events = method == "GET" && path == "/v1/events";
    let is_log = method == "POST" && path == "/v1/log";
    if !is_events && !is_log && (method != "POST" || path != "/v1/rpc") {
        return write_http(
            &mut stream,
            404,
            &serde_json::to_string(&rpc_error_response(
                Value::Null,
                -32601,
                "METHOD_NOT_FOUND",
                "not found",
                None,
            ))
            .expect("response serializes"),
        );
    }
    if token
        .is_some_and(|expected| headers.get("authorization") != Some(&format!("Bearer {expected}")))
    {
        return write_http(
            &mut stream,
            401,
            &serde_json::to_string(&rpc_error_response(
                Value::Null,
                -32003,
                "UNAUTHORIZED",
                "invalid daemon token",
                None,
            ))
            .expect("response serializes"),
        );
    }
    if is_events {
        let last_event_id = headers
            .get("last-event-id")
            .and_then(|value| value.parse::<u64>().ok());
        return handle_event_stream(&mut stream, daemon, last_event_id);
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if length > 64 * 1024 * 1024 {
        return write_http(
            &mut stream,
            413,
            &serde_json::to_string(&rpc_error_response(
                Value::Null,
                -32600,
                "REQUEST_TOO_LARGE",
                "request body is too large",
                None,
            ))
            .expect("response serializes"),
        );
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body)?;
    let request = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    if is_log {
        let level = request.get("level").and_then(Value::as_str).unwrap_or("");
        let message = request.get("message").and_then(Value::as_str).unwrap_or("");
        let fields = request.get("fields").cloned().unwrap_or_else(|| json!({}));
        let response = match tendi_core::logging::log_event(level, message, fields) {
            Ok(()) => json!({}),
            Err(error) => rpc_error_response(
                Value::Null,
                -32000,
                "LOG_WRITE_FAILED",
                &error.to_string(),
                None,
            ),
        };
        return write_http(
            &mut stream,
            200,
            &serde_json::to_string(&response).expect("log response serializes"),
        );
    }
    let response = daemon.handle_json_rpc(request);
    write_http(
        &mut stream,
        200,
        &serde_json::to_string(&response).expect("response serializes"),
    )
}

fn handle_event_stream(
    stream: &mut TcpStream,
    daemon: &Daemon,
    last_event_id: Option<u64>,
) -> std::io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream; charset=utf-8\r\ncache-control: no-cache\r\naccess-control-allow-origin: *\r\naccess-control-allow-headers: content-type, authorization\r\nconnection: keep-alive\r\n\r\n",
    )?;
    stream.flush()?;
    let subscription = daemon.state.events.subscribe_from(last_event_id);
    loop {
        if daemon.is_shutting_down() {
            return Ok(());
        }
        match subscription.recv_timeout(Duration::from_secs(15)) {
            Ok(event) => {
                let payload = serde_json::to_string(&event).expect("event serializes");
                let event = format!(
                    "id: {}\nevent: {}\ndata: {}\n\n",
                    event.id, event.event, payload
                );
                stream.write_all(event.as_bytes())?;
                stream.flush()?;
            }
            Err(RecvTimeoutError::Timeout) => {
                stream.write_all(b": keep-alive\n\n")?;
                stream.flush()?;
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn write_http<W: Write>(stream: &mut W, status: u16, body: &str) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\naccess-control-allow-origin: *\r\naccess-control-allow-headers: content-type, authorization\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(headers.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

#[cfg(test)]
fn cleanup_test_database(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut target = path.as_os_str().to_os_string();
        target.push(suffix);
        let _ = fs::remove_file(PathBuf::from(target));
    }
    let Some(parent) = path.parent() else {
        return;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let lock_prefix = format!("{name}.resource-");
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            if file_name
                .to_str()
                .is_some_and(|value| value.starts_with(&lock_prefix))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
