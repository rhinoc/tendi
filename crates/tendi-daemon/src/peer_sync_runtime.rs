use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::json;
use tendi_core::peer_sync::{
    self, AppliedMutation, MAX_BLOB_BYTES, PEER_SYNC_PROTOCOL_VERSION, PeerSyncConfig,
    PeerSyncRole, WireCommitRequest, WireEventsResponse, WireHelloResponse, WireReconcileRequest,
    WireStatusResponse,
};

use crate::{Daemon, SYNC_CHANGED_EVENT, runtime_event};

const WATCHER_SUPPRESSION_TTL: Duration = Duration::from_secs(3);
const LOCAL_CHANGE_DEBOUNCE: Duration = Duration::from_millis(500);
const MAIN_EVENTS_MAX_WAIT_MS: u64 = 25_000;
const PEER_LONG_POLL_WAIT_MS: u64 = 15_000;
const PEER_RETRY_INITIAL: Duration = Duration::from_secs(2);
const PEER_RETRY_MAX: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub(crate) struct PeerSyncLiveState {
    pub state: String,
    pub bound_addr: Option<String>,
    pub connected_peers: u64,
    pub peer_device_id: Option<String>,
    pub last_error: Option<String>,
}

impl Default for PeerSyncLiveState {
    fn default() -> Self {
        Self {
            state: "off".to_string(),
            bound_addr: None,
            connected_peers: 0,
            peer_device_id: None,
            last_error: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct PeerSyncRuntime {
    generation: AtomicU64,
    lifecycle_lock: Mutex<()>,
    status: Mutex<PeerSyncLiveState>,
    main_sync_lock: Mutex<()>,
    main_rev: Mutex<u64>,
    main_rev_cv: Condvar,
    wake_seq: Mutex<u64>,
    wake_cv: Condvar,
    suppressed_paths: Mutex<BTreeMap<PathBuf, Instant>>,
    blob_index: Mutex<BTreeMap<String, peer_sync::BlobSource>>,
    bonjour_child: Mutex<Option<Child>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl Default for PeerSyncRuntime {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            lifecycle_lock: Mutex::new(()),
            status: Mutex::new(PeerSyncLiveState::default()),
            main_sync_lock: Mutex::new(()),
            main_rev: Mutex::new(0),
            main_rev_cv: Condvar::new(),
            wake_seq: Mutex::new(0),
            wake_cv: Condvar::new(),
            suppressed_paths: Mutex::new(BTreeMap::new()),
            blob_index: Mutex::new(BTreeMap::new()),
            bonjour_child: Mutex::new(None),
            workers: Mutex::new(Vec::new()),
        }
    }
}

impl PeerSyncRuntime {
    pub(crate) fn replace_blob_index(&self, blobs: BTreeMap<String, peer_sync::BlobSource>) {
        if let Ok(mut guard) = self.blob_index.lock() {
            *guard = blobs;
        }
    }

    pub(crate) fn lookup_indexed_blob(&self, sha256: &str) -> Option<peer_sync::BlobSource> {
        self.blob_index
            .lock()
            .ok()
            .and_then(|guard| guard.get(sha256).cloned())
    }
    pub(crate) fn snapshot(&self) -> PeerSyncLiveState {
        self.status
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub(crate) fn is_running_for(&self, config: &PeerSyncConfig) -> bool {
        let state = self.snapshot();
        match config.role {
            PeerSyncRole::Off => state.state == "off",
            PeerSyncRole::Main => state.bound_addr.is_some() && state.state != "error",
            PeerSyncRole::Peer => state.state != "off",
        }
    }

    pub(crate) fn record_suppressed_paths(&self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let expiry = Instant::now() + WATCHER_SUPPRESSION_TTL;
        if let Ok(mut guard) = self.suppressed_paths.lock() {
            let now = Instant::now();
            guard.retain(|_, until| *until > now);
            for path in paths {
                guard.insert(path.clone(), expiry);
                if let Ok(canonical) = path.canonicalize() {
                    guard.insert(canonical, expiry);
                }
            }
        }
    }

    pub(crate) fn all_paths_suppressed(&self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let Ok(mut guard) = self.suppressed_paths.lock() else {
            return false;
        };
        let now = Instant::now();
        guard.retain(|_, until| *until > now);
        paths.iter().all(|path| {
            guard.iter().any(|(suppressed, _)| {
                path == suppressed || path.starts_with(suppressed)
            })
        })
    }

    pub(crate) fn notify_wake(&self) {
        if let Ok(mut seq) = self.wake_seq.lock() {
            *seq = seq.wrapping_add(1);
            self.wake_cv.notify_all();
        }
    }

    pub(crate) fn notify_main_rev(&self, rev: u64) {
        if let Ok(mut current) = self.main_rev.lock() {
            if rev > *current {
                *current = rev;
            }
            self.main_rev_cv.notify_all();
        }
    }

    pub(crate) fn stop(&self) {
        let _guard = self.lifecycle_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_locked();
    }

    fn stop_locked(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.stop_bonjour();
        self.notify_wake();
        self.main_rev_cv.notify_all();
        if let Ok(mut workers) = self.workers.lock() {
            for worker in workers.drain(..) {
                let _ = worker.join();
            }
        }
    }

    fn stop_bonjour(&self) {
        if let Ok(mut guard) = self.bonjour_child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[cfg(target_os = "macos")]
    fn start_bonjour(&self, bound_addr: &std::net::SocketAddr, device_id: &str) {
        if bound_addr.ip().is_loopback() {
            return;
        }
        let machine_name = peer_sync::current_machine_name();
        let port = bound_addr.port().to_string();
        let txt = format!("deviceId={device_id}");
        if let Ok(child) = Command::new("/usr/bin/dns-sd")
            .args([
                "-R",
                &machine_name,
                "_tendi-sync._tcp",
                "local.",
                &port,
                &txt,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Ok(mut guard) = self.bonjour_child.lock() {
                *guard = Some(child);
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn start_bonjour(&self, _bound_addr: &std::net::SocketAddr, _device_id: &str) {}

    pub(crate) fn restart(&self, daemon: &Daemon, config: PeerSyncConfig) {
        let _guard = self.lifecycle_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.stop_locked();
        let epoch = self.generation.load(Ordering::Acquire);
        self.notify_main_rev(config.current_rev);

        match config.role {
            PeerSyncRole::Off => {
                self.set_state(daemon, |state| {
                    *state = PeerSyncLiveState::default();
                });
            }
            PeerSyncRole::Main => {
                let listener = match TcpListener::bind(config.listen_addr.trim()) {
                    Ok(listener) => listener,
                    Err(error) => {
                        self.set_state(daemon, |state| {
                            state.state = "error".to_string();
                            state.bound_addr = None;
                            state.connected_peers = 0;
                            state.last_error = Some(format!(
                                "failed to bind {}: {error}",
                                config.listen_addr
                            ));
                        });
                        return;
                    }
                };
                let local_sock = listener.local_addr().ok();
                let bound = local_sock
                    .map(|addr| addr.to_string())
                    .unwrap_or_else(|| config.listen_addr.clone());
                let _ = listener.set_nonblocking(true);

                if let Some(addr) = local_sock.as_ref() {
                    self.start_bonjour(addr, &config.device_id);
                }

                // Seed initial main scan before accepting peer connections.
                if let Ok(store) = daemon.open_store() {
                    if let Ok((snapshot, _, rev)) =
                        peer_sync::refresh_local_sync_items(&store, &daemon.state.cwd, &config)
                    {
                        self.replace_blob_index(snapshot.blobs);
                        self.notify_main_rev(rev);
                    }
                }

                self.set_state(daemon, |state| {
                    state.state = "listening".to_string();
                    state.bound_addr = Some(bound);
                    state.connected_peers = 0;
                    state.last_error = None;
                });

                let accept_daemon = daemon.clone();
                let accept_token = config.sync_token.clone();
                let accept_worker = thread::Builder::new()
                    .name("tendi-peer-sync-main".into())
                    .spawn(move || main_accept_loop(accept_daemon, listener, accept_token, epoch))
                    .expect("peer sync main listener thread must start");

                let dirty_daemon = daemon.clone();
                let dirty_worker = thread::Builder::new()
                    .name("tendi-peer-sync-main-dirty".into())
                    .spawn(move || main_local_dirty_loop(dirty_daemon, epoch))
                    .expect("peer sync main dirty thread must start");

                if let Ok(mut workers) = self.workers.lock() {
                    workers.push(accept_worker);
                    workers.push(dirty_worker);
                }
            }
            PeerSyncRole::Peer => {
                self.set_state(daemon, |state| {
                    state.state = "waiting".to_string();
                    state.bound_addr = None;
                    state.connected_peers = 0;
                    state.last_error = None;
                });

                let sync_daemon = daemon.clone();
                let sync_worker = thread::Builder::new()
                    .name("tendi-peer-sync-client".into())
                    .spawn(move || peer_sync_loop(sync_daemon, epoch))
                    .expect("peer sync client thread must start");

                let poll_daemon = daemon.clone();
                let poll_worker = thread::Builder::new()
                    .name("tendi-peer-sync-events".into())
                    .spawn(move || peer_events_poll_loop(poll_daemon, epoch))
                    .expect("peer sync events thread must start");

                if let Ok(mut workers) = self.workers.lock() {
                    workers.push(sync_worker);
                    workers.push(poll_worker);
                }
            }
        }
    }

    fn is_active(&self, daemon: &Daemon, epoch: u64) -> bool {
        !daemon.is_shutting_down() && self.generation.load(Ordering::Acquire) == epoch
    }

    fn set_state(&self, daemon: &Daemon, update: impl FnOnce(&mut PeerSyncLiveState)) {
        let state_label = {
            let Ok(mut guard) = self.status.lock() else {
                return;
            };
            update(&mut guard);
            guard.state.clone()
        };
        let (current_rev, last_synced_at) = daemon
            .open_store()
            .and_then(|store| store.peer_sync_config())
            .map(|cfg| (cfg.current_rev, cfg.last_synced_at))
            .unwrap_or((0, None));
        daemon.emit_event(
            SYNC_CHANGED_EVENT,
            runtime_event(
                SYNC_CHANGED_EVENT,
                json!({
                    "state": state_label,
                    "currentRev": current_rev,
                    "lastSyncedAt": last_synced_at,
                }),
            ),
        );
    }
}

// ---------------------------------------------------------------------------
// Main role loops & HTTP server
// ---------------------------------------------------------------------------

fn main_local_dirty_loop(daemon: Daemon, epoch: u64) {
    let runtime = Arc::clone(&daemon.state.peer_sync);
    let mut last_seen = *runtime.wake_seq.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !runtime.is_active(&daemon, epoch) {
            break;
        }
        {
            let guard = runtime.wake_seq.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, _) = runtime
                .wake_cv
                .wait_timeout_while(guard, Duration::from_secs(5), |seq| {
                    *seq == last_seen && runtime.is_active(&daemon, epoch)
                })
                .unwrap_or_else(|e| e.into_inner());
            if !runtime.is_active(&daemon, epoch) {
                break;
            }
            if *guard == last_seen {
                continue;
            }
            last_seen = *guard;
        }
        thread::sleep(LOCAL_CHANGE_DEBOUNCE);
        if !runtime.is_active(&daemon, epoch) {
            break;
        }
        let _sync_guard = runtime.main_sync_lock.lock();
        if let Ok(store) = daemon.open_store() {
            if let Ok(config) = store.peer_sync_config() {
                if config.role == PeerSyncRole::Main {
                    if let Ok((snapshot, changed, rev)) =
                        peer_sync::refresh_local_sync_items(&store, &daemon.state.cwd, &config)
                    {
                        runtime.replace_blob_index(snapshot.blobs);
                        if changed {
                            runtime.notify_main_rev(rev);
                            runtime.set_state(&daemon, |_| {});
                        }
                    }
                }
            }
        }
    }
}

fn main_accept_loop(daemon: Daemon, listener: TcpListener, expected_token: String, epoch: u64) {
    let runtime = Arc::clone(&daemon.state.peer_sync);
    let mut connections: Vec<JoinHandle<()>> = Vec::new();
    loop {
        if !runtime.is_active(&daemon, epoch) {
            break;
        }
        connections.retain(|handle| !handle.is_finished());
        match listener.accept() {
            Ok((stream, _)) => {
                let conn_daemon = daemon.clone();
                let conn_token = expected_token.clone();
                if let Ok(handle) = thread::Builder::new()
                    .name("tendi-peer-sync-conn".into())
                    .spawn(move || handle_sync_http(stream, &conn_daemon, &conn_token, epoch))
                {
                    connections.push(handle);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                tendi_core::logging::global().warn(
                    "peer sync listener accept error",
                    json!({ "error": error.to_string() }),
                );
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    runtime.main_rev_cv.notify_all();
    for handle in connections {
        let _ = handle.join();
    }
}

struct ConnectedPeerGuard {
    daemon: Daemon,
}

impl ConnectedPeerGuard {
    fn enter(daemon: Daemon) -> Self {
        daemon.state.peer_sync.set_state(&daemon, |state| {
            state.connected_peers = state.connected_peers.saturating_add(1);
            if state.state == "listening" {
                state.state = "connected".to_string();
            }
        });
        Self { daemon }
    }
}

impl Drop for ConnectedPeerGuard {
    fn drop(&mut self) {
        self.daemon
            .state
            .peer_sync
            .set_state(&self.daemon, |state| {
                state.connected_peers = state.connected_peers.saturating_sub(1);
                if state.connected_peers == 0 && state.state == "connected" {
                    state.state = "listening".to_string();
                }
            });
    }
}

fn handle_sync_http(mut stream: TcpStream, daemon: &Daemon, expected_token: &str, epoch: u64) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));

    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        let _ = write_http_response(&mut stream, 400, "application/json", b"{\"error\":\"bad request\"}");
        return;
    }
    let method = parts[0];
    let target = parts[1];

    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    // Unauthenticated discovery probe: returns only minimal identity, never token or data.
    if method == "GET" && path == "/sync/v1/hello" {
        let port = stream.local_addr().map(|a| a.port()).unwrap_or(17890);
        let device_id = daemon
            .open_store()
            .and_then(|store| store.peer_sync_config())
            .map(|cfg| cfg.device_id)
            .unwrap_or_default();
        let resp = WireHelloResponse {
            service: "tendi-sync".to_string(),
            protocol_version: PEER_SYNC_PROTOCOL_VERSION,
            device_id,
            machine_name: peer_sync::current_machine_name(),
            port,
        };
        send_json(&mut stream, 200, &resp);
        return;
    }

    let provided_token = headers
        .get("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if !peer_sync::constant_time_eq(provided_token.as_bytes(), expected_token.as_bytes()) {
        let _ = write_http_response(
            &mut stream,
            401,
            "application/json",
            b"{\"error\":\"unauthorized\"}",
        );
        return;
    }

    let content_length: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_length as u64 > MAX_BLOB_BYTES + 4096 {
        let _ = write_http_response(
            &mut stream,
            413,
            "application/json",
            b"{\"error\":\"payload too large\"}",
        );
        return;
    }
    let mut body = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body).is_err() {
        let _ = write_http_response(
            &mut stream,
            400,
            "application/json",
            b"{\"error\":\"truncated body\"}",
        );
        return;
    }

    match (method, path) {
        ("GET", "/sync/v1/status") => {
            let result = daemon.open_store().and_then(|store| store.peer_sync_config());
            match result {
                Ok(config) => {
                    let resp = WireStatusResponse {
                        protocol_version: PEER_SYNC_PROTOCOL_VERSION,
                        device_id: config.device_id,
                        current_rev: config.current_rev,
                    };
                    send_json(&mut stream, 200, &resp);
                }
                Err(error) => send_error(&mut stream, 500, &error.to_string()),
            }
        }
        ("GET", "/sync/v1/events") => {
            let _peer_guard = ConnectedPeerGuard::enter(daemon.clone());
            let after_rev = parse_query_u64(query, "after_rev").unwrap_or(0);
            let wait_ms = parse_query_u64(query, "wait_ms")
                .unwrap_or(MAIN_EVENTS_MAX_WAIT_MS)
                .min(MAIN_EVENTS_MAX_WAIT_MS);
            let deadline = Instant::now() + Duration::from_millis(wait_ms);
            let runtime = &daemon.state.peer_sync;
            let current_rev = loop {
                let guard = runtime.main_rev.lock().unwrap_or_else(|e| e.into_inner());
                if *guard > after_rev || !runtime.is_active(daemon, epoch) {
                    break *guard;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break *guard;
                }
                let slice = remaining.min(Duration::from_millis(250));
                let _ = runtime.main_rev_cv.wait_timeout(guard, slice);
            };
            let resp = WireEventsResponse {
                current_rev,
                changed: current_rev > after_rev,
            };
            send_json(&mut stream, 200, &resp);
        }
        ("POST", "/sync/v1/reconcile") => {
            let Ok(request) = serde_json::from_slice::<WireReconcileRequest>(&body) else {
                send_error(&mut stream, 400, "invalid reconcile request");
                return;
            };
            let _sync_guard = daemon.state.peer_sync.main_sync_lock.lock();
            let result = daemon.open_store().and_then(|store| {
                peer_sync::handle_main_reconcile(
                    &store,
                    &daemon.state.cwd,
                    &daemon.state.database_path,
                    &request,
                )
            });
            match result {
                Ok(resp) => {
                    daemon.state.peer_sync.notify_main_rev(resp.main_rev);
                    daemon.state.peer_sync.set_state(daemon, |state| {
                        state.peer_device_id = Some(request.peer_device_id.clone());
                        state.last_error = None;
                    });
                    send_json(&mut stream, 200, &resp);
                }
                Err(error) => send_error(&mut stream, 500, &format!("{error:#}")),
            }
        }
        ("POST", "/sync/v1/commit") => {
            let Ok(request) = serde_json::from_slice::<WireCommitRequest>(&body) else {
                send_error(&mut stream, 400, "invalid commit request");
                return;
            };
            let _sync_guard = daemon.state.peer_sync.main_sync_lock.lock();
            let result = daemon.open_store().and_then(|store| {
                peer_sync::handle_main_commit(
                    &store,
                    &daemon.state.cwd,
                    &daemon.state.database_path,
                    &request,
                )
            });
            match result {
                Ok((resp, mutations)) => {
                    apply_post_mutation_hooks(daemon, &mutations);
                    daemon.state.peer_sync.notify_main_rev(resp.main_rev);
                    daemon.state.peer_sync.set_state(daemon, |state| {
                        state.peer_device_id = Some(request.peer_device_id.clone());
                        state.last_error = None;
                    });
                    send_json(&mut stream, 200, &resp);
                }
                Err(error) => send_error(&mut stream, 500, &format!("{error:#}")),
            }
        }
        ("PUT", path) if path.starts_with("/sync/v1/blobs/") => {
            let sha = &path["/sync/v1/blobs/".len()..];
            let cache_dir = peer_sync::blob_cache_dir_for_db(&daemon.state.database_path);
            match peer_sync::decompress_and_verify_blob(&body, sha)
                .and_then(|raw| peer_sync::write_cached_blob(&cache_dir, sha, &raw))
            {
                Ok(_) => {
                    let _ = write_http_response(&mut stream, 200, "application/json", b"{\"ok\":true}");
                }
                Err(error) => send_error(&mut stream, 400, &format!("{error:#}")),
            }
        }
        ("GET", path) if path.starts_with("/sync/v1/blobs/") => {
            let sha = &path["/sync/v1/blobs/".len()..];
            let cache_dir = peer_sync::blob_cache_dir_for_db(&daemon.state.database_path);
            let blob = (|| -> anyhow::Result<Option<Vec<u8>>> {
                if let Some(cached) = peer_sync::read_cached_blob(&cache_dir, sha)? {
                    return Ok(Some(cached));
                }
                if let Some(source) = daemon.state.peer_sync.lookup_indexed_blob(sha) {
                    if let Some(bytes) = peer_sync::read_blob_from_source(&source, sha)? {
                        return Ok(Some(bytes));
                    }
                }
                let store = daemon.open_store()?;
                let config = store.peer_sync_config()?;
                let snapshot =
                    peer_sync::scan_local_assets(&store, &daemon.state.cwd, &config.categories)?;
                let found =
                    peer_sync::read_blob_from_snapshot_or_cache(&snapshot, &cache_dir, sha)?;
                daemon.state.peer_sync.replace_blob_index(snapshot.blobs);
                Ok(found)
            })();
            match blob {
                Ok(Some(raw)) => match peer_sync::compress_blob(&raw) {
                    Ok(compressed) => {
                        let _ = write_http_response(
                            &mut stream,
                            200,
                            "application/octet-stream",
                            &compressed,
                        );
                    }
                    Err(error) => send_error(&mut stream, 500, &format!("{error:#}")),
                },
                Ok(None) => send_error(&mut stream, 404, "blob not found"),
                Err(error) => send_error(&mut stream, 500, &format!("{error:#}")),
            }
        }
        _ => send_error(&mut stream, 404, "not found"),
    }
}

// ---------------------------------------------------------------------------
// Peer role loops
// ---------------------------------------------------------------------------

fn peer_sync_loop(daemon: Daemon, epoch: u64) {
    let runtime = Arc::clone(&daemon.state.peer_sync);
    let mut backoff = PEER_RETRY_INITIAL;
    let mut last_seen = *runtime.wake_seq.lock().unwrap_or_else(|e| e.into_inner());
    let mut immediate = true;

    loop {
        if !runtime.is_active(&daemon, epoch) {
            break;
        }
        if !immediate {
            let guard = runtime.wake_seq.lock().unwrap_or_else(|e| e.into_inner());
            let (guard, timed_out) = runtime
                .wake_cv
                .wait_timeout_while(guard, backoff, |seq| {
                    *seq == last_seen && runtime.is_active(&daemon, epoch)
                })
                .unwrap_or_else(|e| e.into_inner());
            if !runtime.is_active(&daemon, epoch) {
                break;
            }
            if *guard != last_seen {
                // Brief debounce for bursty filesystem edits.
                drop(guard);
                thread::sleep(LOCAL_CHANGE_DEBOUNCE);
                if !runtime.is_active(&daemon, epoch) {
                    break;
                }
                last_seen = *runtime.wake_seq.lock().unwrap_or_else(|e| e.into_inner());
            } else if timed_out.timed_out() {
                // Retry after backoff.
            }
        }
        immediate = false;

        runtime.set_state(&daemon, |state| {
            if state.state != "waiting" {
                state.state = "syncing".to_string();
            }
        });

        let cycle = daemon.open_store().and_then(|store| {
            peer_sync::run_peer_sync_cycle(&store, &daemon.state.cwd, &daemon.state.database_path)
        });
        match cycle {
            Ok((mutations, new_rev, main_device_id)) => {
                apply_post_mutation_hooks(&daemon, &mutations);
                runtime.notify_main_rev(new_rev);
                backoff = Duration::from_secs(60);
                runtime.set_state(&daemon, |state| {
                    state.state = "connected".to_string();
                    state.connected_peers = 1;
                    state.peer_device_id = Some(main_device_id);
                    state.last_error = None;
                });
            }
            Err(error) => {
                tendi_core::logging::global().warn(
                    "peer sync cycle failed",
                    json!({ "error": format!("{error:#}") }),
                );
                backoff = if backoff >= PEER_RETRY_MAX {
                    PEER_RETRY_MAX
                } else {
                    (backoff * 2).min(PEER_RETRY_MAX)
                };
                runtime.set_state(&daemon, |state| {
                    state.state = "waiting".to_string();
                    state.connected_peers = 0;
                    state.last_error = Some(format!("{error:#}"));
                });
            }
        }
    }
}

fn peer_events_poll_loop(daemon: Daemon, epoch: u64) {
    let runtime = Arc::clone(&daemon.state.peer_sync);
    let mut backoff = PEER_RETRY_INITIAL;
    loop {
        if !runtime.is_active(&daemon, epoch) {
            break;
        }
        let Ok(store) = daemon.open_store() else {
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        let Ok(config) = store.peer_sync_config() else {
            thread::sleep(Duration::from_secs(2));
            continue;
        };
        if config.role != PeerSyncRole::Peer {
            break;
        }
        let after_rev = config.current_rev;
        match peer_sync::poll_main_events(
            &config.remote_url,
            &config.sync_token,
            after_rev,
            PEER_LONG_POLL_WAIT_MS,
        ) {
            Ok(events) => {
                backoff = PEER_RETRY_INITIAL;
                if events.changed {
                    runtime.notify_wake();
                    // Give peer_sync_loop a moment to commit the new rev before re-polling.
                    thread::sleep(Duration::from_millis(200));
                }
            }
            Err(_) => {
                let deadline = Instant::now() + backoff;
                backoff = (backoff * 2).min(PEER_RETRY_MAX);
                while Instant::now() < deadline && runtime.is_active(&daemon, epoch) {
                    thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Post-mutation suppression + projection invalidation
// ---------------------------------------------------------------------------

fn apply_post_mutation_hooks(daemon: &Daemon, mutations: &[AppliedMutation]) {
    if mutations.is_empty() {
        return;
    }
    let all_paths = mutations
        .iter()
        .flat_map(|m| m.mutated_paths.iter().cloned())
        .collect::<Vec<_>>();
    daemon.state.peer_sync.record_suppressed_paths(&all_paths);

    let skill_paths = mutations
        .iter()
        .filter(|m| m.kind == peer_sync::SyncItemKind::Skill)
        .flat_map(|m| m.mutated_paths.iter().cloned())
        .collect::<Vec<_>>();
    if !skill_paths.is_empty() {
        let _ = daemon.invalidate_skill_projection(&skill_paths);
        daemon.schedule_projection_refresh("skills");
        let path_strings = skill_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        daemon.emit_event(
            crate::SKILL_CHANGED_EVENT,
            runtime_event(crate::SKILL_CHANGED_EVENT, json!({ "paths": path_strings })),
        );
    }

    let has_config_change = mutations.iter().any(|m| {
        matches!(
            m.kind,
            peer_sync::SyncItemKind::Mcp | peer_sync::SyncItemKind::Hook
        )
    });
    if has_config_change {
        let _ = daemon.invalidate_config_projections();
        daemon.schedule_projection_refresh("mcp");
        daemon.schedule_projection_refresh("hooks");
    }

    let rule_paths = mutations
        .iter()
        .filter(|m| m.kind == peer_sync::SyncItemKind::Rule)
        .flat_map(|m| m.mutated_paths.iter().cloned())
        .collect::<Vec<_>>();
    if !rule_paths.is_empty() {
        if let Ok(store) = daemon.open_store() {
            let _ = store.invalidate_projection_resources(
                "rules",
                &daemon.state.cwd,
                &rule_paths,
                true,
            );
        }
        daemon.schedule_projection_refresh("rules");
    }
}

// ---------------------------------------------------------------------------
// HTTP response helpers
// ---------------------------------------------------------------------------

fn parse_query_u64(query: &str, key: &str) -> Option<u64> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.parse().ok()).flatten()
    })
}

fn send_json<T: serde::Serialize>(stream: &mut TcpStream, status: u16, value: &T) {
    match serde_json::to_vec(value) {
        Ok(body) => {
            let _ = write_http_response(stream, status, "application/json", &body);
        }
        Err(error) => send_error(stream, 500, &error.to_string()),
    }
}

fn send_error(stream: &mut TcpStream, status: u16, message: &str) {
    let body = serde_json::to_vec(&json!({ "error": message })).unwrap_or_default();
    let _ = write_http_response(stream, status, "application/json", &body);
}

fn write_http_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()
}
