use super::*;
use std::{
    fs, thread,
    time::{SystemTime, UNIX_EPOCH},
};

static TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn session_app_resume_capability_survives_snapshot_list_and_watch_boundaries() {
    let root = temp_workspace().join("session-resume-capability");
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let scope = daemon_scope_key(&daemon).unwrap();
    let sessions: Vec<tendi_core::SessionRecord> = serde_json::from_value(json!([
        {"id": "custom", "agent": "codex", "path": root.join("home/sessions/custom.jsonl")},
        {"id": "default", "agent": "codex", "path": PathBuf::from(std::env::var_os("HOME").unwrap()).join(".codex/sessions/default.jsonl")},
        {"id": "claude", "agent": "claude", "path": root.join("claude.jsonl")},
        {"id": "cursor", "agent": "cursor", "path": root.join("cursor.jsonl")}
    ])).unwrap();
    store
        .save_sessions_at_for_scope(
            &scope,
            &tendi_core::sessions::SessionScan {
                sessions: sessions.clone(),
                warnings: Vec::new(),
            },
            1,
        )
        .unwrap();
    let snapshot = daemon.sessions_snapshot().unwrap();
    let page = daemon
        .sessions_list(
            serde_json::from_value(json!({
                "query": "", "sortKey": "title", "sortDirection": "asc", "page": 1,
                "pageSize": 20, "showChildSessions": true, "selectedProjectKeys": []
            }))
            .unwrap(),
        )
        .unwrap();
    let runtime_schema::RuntimeEventPayload::SessionsScan(event) = runtime_event(
        SESSION_SCAN_EVENT,
        json!({
            "generation": 1, "phase": "watch", "upserts": sessions, "deleted": [],
            "scanned": 4, "complete": true, "error": null
        }),
    ) else {
        panic!("expected session scan event")
    };
    for records in [&snapshot.payload, &page.rows, &event.upserts] {
        assert_eq!(records.len(), 4);
        for record in records {
            assert_eq!(
                record.app_resume_supported,
                Some(matches!(record.id.as_str(), "default" | "claude"))
            );
        }
    }
    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cursor_sdk_archive_boundary_updates_the_selected_session_in_a_shared_index() {
    let root = temp_workspace().join("sdk-archive-boundary");
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let scope = daemon_scope_key(&daemon).unwrap();
    let path = root.join(".cursor/projects/work/sdk-agent-store/workspace/index.db");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let native = rusqlite::Connection::open(&path).unwrap();
    native.execute_batch("CREATE TABLE agents(agent_id TEXT PRIMARY KEY,workspace_ref TEXT,status TEXT,active_run_id TEXT,latest_checkpoint_ref_json TEXT,name TEXT,metadata_json TEXT,created_at TEXT,updated_at TEXT);").unwrap();
    for id in ["sdk-one", "sdk-two"] {
        native.execute("INSERT INTO agents VALUES(?1,'/tmp/sdk-workspace','IDLE',NULL,NULL,?1,'{}','2026-05-28T20:26:40.000Z','2026-05-28T20:26:40.000Z')",[id]).unwrap();
    }
    let scan = tendi_core::sessions::scan_session_paths(&[path.clone()], &Default::default());
    assert!(scan.warnings.is_empty());
    assert_eq!(scan.sessions.len(), 2);
    store.save_sessions_at_for_scope(&scope, &scan, 1).unwrap();
    for archived in [true, false] {
        let result = daemon.session_set_archived(serde_json::from_value(json!({"session":{"id":"sdk-two","agent":"cursor","path":path},"archived":archived})).unwrap()).unwrap();
        assert_eq!(result.id, "sdk-two");
        assert_eq!(result.archived, Some(archived));
        assert_eq!(result.archive_supported, Some(true));
        assert_eq!(result.resumable, Some(false));
        let snapshot = daemon.sessions_snapshot().unwrap();
        assert_eq!(snapshot.payload.len(), 2);
        assert_eq!(
            snapshot
                .payload
                .iter()
                .find(|session| session.id == "sdk-one")
                .unwrap()
                .archived,
            Some(false)
        );
        assert_eq!(
            snapshot
                .payload
                .iter()
                .find(|session| session.id == "sdk-two")
                .unwrap()
                .archived,
            Some(archived)
        );
    }
    native.execute_batch("DROP TABLE agents;").unwrap();
    assert!(process_session_watch_paths_once(&daemon, &[path], &scope).is_err());
    assert_eq!(daemon.sessions_snapshot().unwrap().payload.len(), 2);
    daemon.shutdown();
    drop(native);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn session_archive_boundary_exposes_state_and_rejects_unsupported_providers() {
    let root = temp_workspace().join("archive-boundary");
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let scope = daemon_scope_key(&daemon).unwrap();
    let path = root.join("custom-codex-home/archived_sessions/session-id.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, concat!(
        "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/tmp/project\"}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Archive boundary fixture\"}]}}\n",
    )).unwrap();
    let scan = tendi_core::sessions::scan_session_paths(&[path.clone()], &Default::default());
    assert_eq!(scan.sessions.len(), 1);
    store.save_sessions_at_for_scope(&scope, &scan, 1).unwrap();
    let result = daemon
        .session_set_archived(
            serde_json::from_value(json!({
                "session": {"id": "session-id", "agent": "codex", "path": path}, "archived": true,
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(result.archived, Some(true));
    assert_eq!(result.path, path.display().to_string());
    assert_eq!(
        daemon.sessions_snapshot().unwrap().payload[0].archived,
        Some(true)
    );

    let unsupported: tendi_core::SessionRecord = serde_json::from_value(json!({
        "id": "claude-id", "agent": "claude", "path": root.join("claude.jsonl"),
    }))
    .unwrap();
    store
        .apply_session_changes_for_scope(&scope, &[unsupported.clone()], &[])
        .unwrap();
    let error = daemon.session_set_archived(serde_json::from_value(json!({
        "session": {"id": unsupported.id, "agent": "claude", "path": unsupported.path}, "archived": true,
    })).unwrap()).unwrap_err();
    assert!(error.message.contains("not supported"));
    assert_eq!(
        store
            .list_sessions_for_scope(&scope)
            .unwrap()
            .sessions
            .len(),
        2
    );
    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn session_archive_move_updates_projection_and_preserves_session_identity() {
    let root = temp_workspace().join("archive-projection");
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let scope = daemon_scope_key(&daemon).unwrap();
    let live = root.join("custom-codex-home/sessions/session-id.jsonl");
    let archived = root.join("custom-codex-home/archived_sessions/session-id.jsonl");
    fs::create_dir_all(live.parent().unwrap()).unwrap();
    fs::create_dir_all(archived.parent().unwrap()).unwrap();
    fs::write(&live, concat!(
        "{\"type\":\"session_meta\",\"payload\":{\"cwd\":\"/tmp/project\"}}\n",
        "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Archive projection fixture\"}]}}\n",
    )).unwrap();
    let scan = tendi_core::sessions::scan_session_paths(&[live.clone()], &Default::default());
    store.save_sessions_at_for_scope(&scope, &scan, 1).unwrap();
    for (source, target, archived_state) in [(&live, &archived, true), (&archived, &live, false)] {
        fs::rename(source, target).unwrap();
        let (upserts, deleted, _, base, revision, _) =
            process_session_watch_paths_once(&daemon, &[source.clone(), target.clone()], &scope)
                .unwrap();
        assert_eq!(upserts.len(), 1);
        assert!(deleted.is_empty());
        assert!(revision > base);
        assert_eq!(&upserts[0].path, target);
        assert_eq!(upserts[0].archived, Some(archived_state));
        let snapshot = daemon.sessions_snapshot().unwrap();
        assert_eq!(snapshot.payload.len(), 1);
        assert_eq!(snapshot.payload[0].id, "session-id");
        assert_eq!(snapshot.payload[0].archived, Some(archived_state));
        assert_eq!(snapshot.payload[0].path, target.display().to_string());
    }
    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sqlite_database_error_classification_separates_locks_from_recovery_errors() {
    let cases = [
        (
            rusqlite::ffi::SQLITE_BUSY,
            tendi_core::storage::DatabaseErrorKind::Busy,
            false,
        ),
        (
            rusqlite::ffi::SQLITE_LOCKED,
            tendi_core::storage::DatabaseErrorKind::Locked,
            false,
        ),
        (
            rusqlite::ffi::SQLITE_IOERR_SHORT_READ,
            tendi_core::storage::DatabaseErrorKind::Io,
            true,
        ),
        (
            rusqlite::ffi::SQLITE_CORRUPT,
            tendi_core::storage::DatabaseErrorKind::Corrupt,
            true,
        ),
        (
            rusqlite::ffi::SQLITE_NOTADB,
            tendi_core::storage::DatabaseErrorKind::NotADatabase,
            true,
        ),
        (
            rusqlite::ffi::SQLITE_CANTOPEN,
            tendi_core::storage::DatabaseErrorKind::CannotOpen,
            true,
        ),
        (
            rusqlite::ffi::SQLITE_FULL,
            tendi_core::storage::DatabaseErrorKind::DiskFull,
            false,
        ),
        (
            rusqlite::ffi::SQLITE_READONLY,
            tendi_core::storage::DatabaseErrorKind::ReadOnly,
            false,
        ),
    ];

    for (code, expected_kind, requires_recovery) in cases {
        let error = anyhow::Error::new(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(code),
            None,
        ));
        assert_eq!(
            tendi_core::storage::database_error_kind(&error),
            Some(expected_kind)
        );
        assert_eq!(
            tendi_core::storage::is_database_recovery_error(&error),
            requires_recovery
        );
    }

    assert_eq!(
        tendi_core::storage::database_error_kind_from_message("database is locked"),
        Some(tendi_core::storage::DatabaseErrorKind::Locked)
    );
    assert!(!tendi_core::storage::is_database_recovery_error_message(
        "database is locked"
    ));
    assert!(tendi_core::storage::is_database_recovery_error_message(
        "database disk image is malformed"
    ));
    let lock_error = core_error("database is locked");
    assert_eq!(
        lock_error
            .data
            .as_ref()
            .and_then(|data| data["recovery"].as_bool()),
        Some(false)
    );
}

#[test]
fn transient_storage_recovery_failures_remain_retryable() {
    assert!(storage_recovery_failure_is_transient("disk I/O error"));
    assert!(storage_recovery_failure_is_transient(
        "database health probe quick_check returned *** in database main ***\nTree 33 page 33: unable to get the page. error code=522"
    ));
    assert!(!storage_recovery_failure_is_transient(
        "database disk image is malformed"
    ));
    assert!(!storage_recovery_failure_is_transient(
        "file is not a database"
    ));
}

#[test]
fn failed_storage_recovery_enters_terminal_degraded_state() {
    let root = temp_workspace();
    let database_path = root.with_extension("sqlite3");
    fs::write(&database_path, b"not a sqlite database").unwrap();
    let mut daemon = Daemon::with_database(root.clone(), database_path.clone(), false);
    daemon.test_database_path = Some(database_path.clone());

    let first = match daemon.open_store() {
        Ok(_) => panic!("invalid database must fail recovery"),
        Err(error) => error,
    };
    assert!(!first.to_string().starts_with("database is degraded:"));
    assert!(daemon.is_storage_degraded());

    let second = match daemon.open_store() {
        Ok(_) => panic!("degraded database must reject subsequent opens"),
        Err(error) => error,
    };
    assert!(second.to_string().starts_with("database is degraded:"));
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn session_search_worker_stops_after_terminal_storage_degradation() {
    let root = temp_workspace();
    let database_path = root.with_extension("sqlite3");
    fs::write(&database_path, b"not a sqlite database").unwrap();
    let mut daemon = Daemon::with_database(root.clone(), database_path.clone(), false);
    daemon.test_database_path = Some(database_path);
    assert!(daemon.open_store().is_err());

    let worker_daemon = daemon.clone();
    let worker = thread::spawn(move || session_search_loop(worker_daemon));
    let mut exited = worker.is_finished();
    for _ in 0..20 {
        if exited {
            break;
        }
        thread::sleep(Duration::from_millis(5));
        exited = worker.is_finished();
    }
    daemon.shutdown();
    let join_result = worker.join();

    assert!(
        exited,
        "degraded search worker must stop instead of retrying"
    );
    assert!(join_result.is_ok());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn recovery_waits_for_shared_cross_process_database_lease() {
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let store = daemon.open_store().unwrap();
    let lease = tendi_core::coordination::ResourceLease::acquire(
        &daemon.state.database_path,
        "database-writer",
    )
    .unwrap();
    let recovery_daemon = daemon.clone();
    let recovery = thread::spawn(move || {
        recovery_daemon.recover_storage_inner("lease test".to_string(), None, None)
    });

    thread::sleep(Duration::from_millis(100));
    assert!(
        !recovery.is_finished(),
        "recovery must wait for the database lease"
    );
    drop(lease);
    assert!(
        recovery.join().unwrap(),
        "recovery should finish after lease release"
    );

    drop(store);
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn event_emit_uses_unavailable_revision_without_opening_database() {
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let database_path = daemon.state.database_path.clone();
    assert!(!database_path.exists());
    let subscription = daemon.subscribe_events();
    daemon.emit_event(
        PROJECTION_CHANGED_EVENT,
        runtime_event(
            PROJECTION_CHANGED_EVENT,
            json!({ "domain": "rules", "error": Value::Null }),
        ),
    );
    let event = subscription.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(event.revision, None);
    assert!(!database_path.exists());
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

struct ShortWriter {
    bytes: Vec<u8>,
    max_write: usize,
}

impl Write for ShortWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = bytes.len().min(self.max_write);
        self.bytes.extend_from_slice(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn temp_workspace() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "tendi-daemon-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join(".agents/skills/demo")).unwrap();
    fs::write(
        root.join(".agents/skills/demo/SKILL.md"),
        "---\nname: demo\ndescription: Demo\n---\n\n# Demo\n",
    )
    .unwrap();
    root
}

fn test_daemon(cwd: PathBuf) -> Daemon {
    fs::create_dir_all(&cwd).unwrap();
    let database_path = cwd.with_extension("sqlite3");
    let mut daemon = Daemon::with_database(cwd, database_path.clone(), true);
    daemon.test_database_path = Some(database_path);
    daemon
}

fn test_daemon_without_background(cwd: PathBuf) -> Daemon {
    fs::create_dir_all(&cwd).unwrap();
    let database_path = cwd.with_extension("sqlite3");
    let mut daemon = Daemon::with_database(cwd, database_path.clone(), false);
    daemon.test_database_path = Some(database_path);
    daemon
}

#[test]
fn rule_file_watcher_matches_existing_and_new_files_in_watched_directories() {
    let root = temp_workspace();
    let directory = root.join("rule-files");
    fs::create_dir_all(&directory).unwrap();
    let existing = directory.join("existing.md");
    fs::write(&existing, "rule").unwrap();
    let daemon = test_daemon_without_background(root.clone());
    {
        let mut watcher = daemon.state.rule_runtime.watcher.lock().unwrap();
        watcher.watched_dirs.insert(directory.clone());
        watcher.watched_files.insert(existing.clone());
    }

    assert_eq!(
        daemon.rule_paths_for_watch_event(&existing),
        vec![existing.clone()]
    );
    let added = directory.join("added.md");
    assert_eq!(daemon.rule_paths_for_watch_event(&added), vec![added]);
    assert!(
        daemon
            .rule_paths_for_watch_event(&root.join("unrelated.md"))
            .is_empty()
    );

    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn external_rule_edit_refreshes_the_rules_projection() {
    let root = temp_workspace();
    let directory = root.join(".cursor/rules");
    fs::create_dir_all(&directory).unwrap();
    let entry = directory.join("external.mdc");
    #[cfg(unix)]
    let path = {
        let target = root.join("target.md");
        std::os::unix::fs::symlink(&target, &entry).unwrap();
        target
    };
    #[cfg(not(unix))]
    let path = entry.clone();
    fs::write(&path, "before\n").unwrap();
    let resolved = path.canonicalize().unwrap();
    let daemon = test_daemon(root.clone());
    let original_sha = daemon
        .rules_projection()
        .unwrap()
        .rules
        .into_iter()
        .find(|rule| rule.resolved_path == resolved)
        .expect("test rule is discovered")
        .sha256;
    daemon.rules_list_grouped().unwrap();
    {
        let watcher = daemon.state.rule_runtime.watcher.lock().unwrap();
        assert!(watcher.watched_files.contains(&resolved));
        assert!(
            watcher.watched_files.contains(
                &directory
                    .canonicalize()
                    .unwrap()
                    .join(entry.file_name().unwrap())
            )
        );
        assert!(
            watcher
                .watched_dirs
                .contains(&directory.canonicalize().unwrap())
        );
    }
    let events = daemon.subscribe_events();
    thread::sleep(Duration::from_millis(300));

    fs::write(&path, "after\n").unwrap();

    let mut refreshed = false;
    let mut projection_errors = Vec::new();
    for _ in 0..50 {
        let Ok(event) = events.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        if event.event == PROJECTION_CHANGED_EVENT && event.payload["domain"] == "rules" {
            if event.payload["error"].is_null() {
                refreshed = true;
                break;
            }
            projection_errors.push(event.payload["error"].clone());
        }
    }
    assert!(
        refreshed,
        "external rule edit should refresh its projection; errors: {projection_errors:?}"
    );
    let updated_sha = daemon
        .rules_list_grouped()
        .unwrap()
        .into_iter()
        .find(|rule| Path::new(&rule.resolved_path) == resolved)
        .expect("updated rule remains discoverable")
        .sha256;
    assert_ne!(updated_sha, original_sha);

    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

fn test_store(daemon: &Daemon) -> tendi_core::storage::Store {
    tendi_core::storage::Store::open(&daemon.state.database_path).unwrap()
}

fn listed_skill_id(response: &Value, name: &str) -> String {
    response
        .as_array()
        .and_then(|skills| skills.iter().find(|skill| skill["name"] == name))
        .and_then(|skill| skill["id"].as_str())
        .unwrap_or_else(|| panic!("skill {name} was not present in listing: {response}"))
        .to_string()
}

#[test]
fn skill_update_preview_is_not_recorded_as_a_runtime_operation() {
    assert!(!should_record_runtime_operation(
        "skills_update_many",
        &json!({ "dryRun": true })
    ));
    assert!(should_record_runtime_operation(
        "skills_update_many",
        &json!({ "dryRun": false })
    ));
    assert!(should_record_runtime_operation(
        "skills_delete_many",
        &json!({})
    ));
}

#[test]
fn skill_watcher_ignores_tendi_atomic_write_temporary_paths() {
    assert!(is_skill_watcher_transient_path(Path::new(
        "/tmp/demo/.SKILL.md.tendi-tmp-123-1"
    )));
    assert!(is_skill_watcher_transient_path(Path::new(
        "/tmp/demo/agents/.openai.yaml.tendi-tmp-123-2"
    )));
    assert!(!is_skill_watcher_transient_path(Path::new(
        "/tmp/demo/SKILL.md"
    )));
}

#[test]
fn skill_reconciliation_failure_backoff_is_scoped_and_event_resettable() {
    let root = temp_workspace();
    let other = root.join("other-workspace");
    fs::create_dir_all(&other).unwrap();
    let daemon = test_daemon_without_background(root.clone());
    let workspace = tendi_core::storage::canonical_workspace_root(&root);
    let other_workspace = tendi_core::storage::canonical_workspace_root(&other);

    daemon.record_skill_reconciliation_failure(&workspace, "invalid skill metadata");
    assert!(!daemon.skill_reconciliation_retry_ready(&workspace));
    assert!(daemon.skill_reconciliation_retry_ready(&other_workspace));
    let first_delay = daemon
        .state
        .skill_reconciliation_backoff
        .lock()
        .unwrap()
        .get(&workspace)
        .unwrap()
        .delay;

    daemon.record_skill_reconciliation_failure(&workspace, "invalid skill metadata");
    let second_delay = daemon
        .state
        .skill_reconciliation_backoff
        .lock()
        .unwrap()
        .get(&workspace)
        .unwrap()
        .delay;
    assert!(second_delay > first_delay);

    daemon.invalidate_skill_projection(&[]).unwrap();
    assert!(daemon.skill_reconciliation_retry_ready(&workspace));
    daemon.shutdown();
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn permanent_skill_parse_failure_waits_for_a_filesystem_event() {
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let workspace = tendi_core::storage::canonical_workspace_root(&root);

    daemon.record_skill_reconciliation_failure(
        &workspace,
        "failed to parse /tmp/SKILL.md: invalid frontmatter",
    );
    assert!(!daemon.skill_reconciliation_retry_ready(&workspace));

    daemon.invalidate_skill_projection(&[]).unwrap();
    assert!(daemon.skill_reconciliation_retry_ready(&workspace));
    daemon.shutdown();
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}

fn run_method(daemon: &Daemon, method: &str, params: Value) -> Result<Value, DaemonError> {
    daemon.execute_method(method, &params)
}

fn projection_domain_for_method(method: &str) -> Option<&'static str> {
    match method {
        "agents_list" => Some("agents"),
        "skills_list" => Some("skills"),
        "rules_list" | "rules_list_grouped" => Some("rules"),
        "hooks_list" => Some("hooks"),
        "mcp_list" => Some("mcp"),
        _ => None,
    }
}

fn run_method_ok(daemon: &Daemon, method: &str, params: Value) -> Value {
    let subscription = projection_domain_for_method(method).map(|_| daemon.subscribe_events());
    let result = run_method(daemon, method, params.clone())
        .unwrap_or_else(|error| panic!("test command failed: {error:?}"));
    let Some(domain) = projection_domain_for_method(method) else {
        return result;
    };
    let store = test_store(&daemon);
    let status = store.projection_status(domain, daemon.cwd()).unwrap();
    if status == tendi_core::storage::ProjectionStatus::Fresh {
        return result;
    }
    let Some(subscription) = subscription else {
        return result;
    };
    for _ in 0..300 {
        let _ = subscription.recv_timeout(Duration::from_millis(100));
        if store.projection_status(domain, daemon.cwd()).unwrap()
            == tendi_core::storage::ProjectionStatus::Fresh
        {
            return run_method(daemon, method, params)
                .unwrap_or_else(|error| panic!("test command failed: {error:?}"));
        }
    }
    result
}

#[test]
fn prompt_save_rejects_empty_title_as_invalid_argument() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let error = run_method(
        &daemon,
        "prompt_save",
        json!({
            "title": "  \n\t",
            "tags": [],
            "body": "Body"
        }),
    )
    .expect_err("empty title should fail");
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert_eq!(error.message, "missing or empty argument: title");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn bundled_skill_install_uses_requested_agent_and_defaults_to_shared() {
    assert_eq!(
        bundled_skill_agent(Some(runtime_schema::AgentKind::Claude)),
        tendi_core::AgentKind::Claude
    );
    assert_eq!(
        bundled_skill_agent(Some(runtime_schema::AgentKind::Codex)),
        tendi_core::AgentKind::Codex
    );
    assert_eq!(bundled_skill_agent(None), tendi_core::AgentKind::Shared);
}

#[cfg(unix)]
#[test]
fn skills_set_materializes_a_read_only_skill_before_provider_writes() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join("vendor/example");
    let target = root.join(".agents/skills/example");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        "---\nname: example\ndescription: Example\n---\n\n# Example\n",
    )
    .unwrap();
    symlink(&source, &target).unwrap();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o555)).unwrap();
    let source_before = fs::read_to_string(source.join("SKILL.md")).unwrap();

    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let skill_id = listed_skill_id(&listed, "example");
    run_method(
        &daemon,
        "skills_set",
        json!({
            "skillIds": [skill_id],
            "visibility": "manual",
            "dryRun": false
        }),
    )
    .unwrap();

    assert!(fs::symlink_metadata(&target).unwrap().is_dir());
    assert_eq!(
        fs::read_to_string(source.join("SKILL.md")).unwrap(),
        source_before
    );
    assert_ne!(
        fs::read_to_string(target.join("SKILL.md")).unwrap(),
        source_before
    );
    assert!(target.join("agents/openai.yaml").is_file());

    fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn sessions_scan_start_marks_current_scan_as_not_started() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    daemon
        .state
        .session_runtime
        .generation
        .store(7, Ordering::SeqCst);
    daemon
        .state
        .session_runtime
        .watch_revision
        .store(3, Ordering::Release);
    daemon
        .state
        .session_runtime
        .completed_revision
        .store(3, Ordering::Release);

    let result = daemon.sessions_scan_start().unwrap();

    assert_eq!(result.generation, 7);
    assert!(!result.started);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn legacy_background_sync_does_not_publish_a_receiving_devices_inventory() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let checkout = root.join("sync-checkout");
    daemon
        .open_store()
        .unwrap()
        .save_skill_backup_config(&tendi_core::skill_backup::BackupConfig::new(
            "",
            checkout.clone(),
        ))
        .unwrap();
    let response = daemon.skills_backup_sync().unwrap();
    assert!(!response.scheduled);
    assert!(!checkout.exists());
    let _ = fs::remove_dir_all(root);
}

fn publish_pull_test_artifacts(
    checkout: &Path,
    artifacts: Vec<(tendi_core::skill_backup::BackupArtifact, String)>,
) {
    fs::create_dir_all(checkout).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(checkout)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    if !checkout.join(".git").exists() {
        git(&["init", "--quiet"]);
    }
    let mut manifest = tendi_core::skill_backup::BackupManifest::default();
    manifest.version = 1;
    for (mut artifact, content) in artifacts {
        let path = if artifact.category == "rules" {
            "rule.md"
        } else {
            "entry.json"
        };
        let destination = checkout.join(&artifact.category).join(&artifact.id);
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join(path), &content).unwrap();
        artifact.files = vec![tendi_core::skill_backup::BackupFile {
            path: path.into(),
            sha256: tendi_core::rules::read_rule_file_at_path(&destination.join(path))
                .unwrap()
                .sha256,
            size: content.len() as u64,
        }];
        manifest.artifacts.push(artifact);
    }
    tendi_core::skill_backup::write_snapshot(&manifest, checkout).unwrap();
    git(&["add", "--all"]);
    git(&[
        "-c",
        "user.name=Tendi test",
        "-c",
        "user.email=tendi-test@example.com",
        "commit",
        "--quiet",
        "-m",
        "publish test set",
    ]);
}

#[test]
fn daemon_pull_admits_provider_config_paths_and_tracks_entry_removal() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let checkout = root.join("sync-checkout");
    let prefix = root.file_name().unwrap().to_string_lossy();
    let mut artifacts = Vec::new();
    let mut targets = Vec::new();
    for agent in [
        tendi_core::AgentKind::Codex,
        tendi_core::AgentKind::Claude,
        tendi_core::AgentKind::Cursor,
    ] {
        let is_toml = agent == tendi_core::AgentKind::Codex;
        let relative = format!("{prefix}/config.{}", if is_toml { "toml" } else { "json" });
        let skill_root = tendi_core::skill_targets::skill_target_root(
            &root,
            &agent.into(),
            tendi_core::SkillInstallScope::Global,
        )
        .unwrap();
        let target = skill_root.parent().unwrap().join(&relative);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(
            &target,
            if is_toml {
                "title = 'keep'\n[mcp_servers.local]\ncommand = 'local'\n"
            } else {
                "{\"title\":\"keep\",\"mcpServers\":{\"local\":{\"command\":\"local\"}}}\n"
            },
        )
        .unwrap();
        artifacts.push((
            tendi_core::skill_backup::BackupArtifact {
                id: format!("mcp-{}", agent.label()),
                category: "mcp".into(),
                name: "synced".into(),
                agent: agent.label().into(),
                source_relative_path: relative,
                entry_key: "synced".into(),
                entry_selector: vec![if is_toml { "mcp_servers" } else { "mcpServers" }.into()],
                files: vec![],
            },
            "{\n  \"command\": \"synced\"\n}\n".into(),
        ));
        targets.push(target);
    }
    publish_pull_test_artifacts(&checkout, artifacts);
    daemon
        .open_store()
        .unwrap()
        .save_skill_backup_config(&tendi_core::skill_backup::BackupConfig::new(
            "",
            checkout.clone(),
        ))
        .unwrap();
    let request = json!({"target": "shared", "scope": "project", "dryRun": true});
    let preview = run_method_ok(&daemon, "skills_backup_pull", request.clone());
    let applied = run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({
            "target": "shared", "scope": "project", "confirmed": true, "revision": preview["revision"],
        }),
    );
    assert!(
        applied["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|operation| operation["status"] == "restored")
    );
    for target in &targets {
        let content = fs::read_to_string(target).unwrap();
        assert!(content.contains("synced"));
        assert!(content.contains("local"));
        assert!(content.contains("keep"));
    }
    let repeated = run_method_ok(&daemon, "skills_backup_pull", request.clone());
    assert!(
        repeated["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|operation| operation["status"] == "current")
    );

    publish_pull_test_artifacts(&checkout, vec![]);
    let preview = run_method_ok(&daemon, "skills_backup_pull", request);
    let removed = run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({
            "target": "shared", "scope": "project", "confirmed": true, "revision": preview["revision"],
        }),
    );
    assert!(
        removed["operations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|operation| operation["status"] == "removed")
    );
    for target in targets {
        let content = fs::read_to_string(&target).unwrap();
        assert!(!content.contains("synced"));
        assert!(content.contains("local"));
        assert!(content.contains("keep"));
        fs::remove_dir_all(target.parent().unwrap()).unwrap();
    }
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn daemon_pull_invalidates_rules_without_relying_on_file_watchers() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let checkout = root.join("sync-checkout");
    let relative = format!("{}/AGENTS.md", root.file_name().unwrap().to_string_lossy());
    let skill_root = tendi_core::skill_targets::skill_target_root(
        &root,
        &tendi_core::AgentKind::Codex.into(),
        tendi_core::SkillInstallScope::Global,
    )
    .unwrap();
    let target = skill_root.parent().unwrap().join(&relative);
    publish_pull_test_artifacts(
        &checkout,
        vec![(
            tendi_core::skill_backup::BackupArtifact {
                id: "global-rule".into(),
                category: "rules".into(),
                name: "AGENTS.md".into(),
                agent: "codex".into(),
                source_relative_path: relative,
                ..Default::default()
            },
            "Published rule\n".into(),
        )],
    );
    let store = daemon.open_store().unwrap();
    store
        .save_skill_backup_config(&tendi_core::skill_backup::BackupConfig::new(
            "",
            checkout.clone(),
        ))
        .unwrap();
    let preview = run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({"target": "shared", "scope": "project", "dryRun": true}),
    );
    assert_eq!(
        store.projection_status("rules", &root).unwrap(),
        tendi_core::storage::ProjectionStatus::Fresh
    );
    run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({
            "target": "shared", "scope": "project", "confirmed": true, "revision": preview["revision"],
        }),
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "Published rule\n");
    assert_ne!(
        store.projection_status("rules", &root).unwrap(),
        tendi_core::storage::ProjectionStatus::Fresh
    );
    publish_pull_test_artifacts(&checkout, vec![]);
    let preview = run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({"target": "shared", "scope": "project", "dryRun": true}),
    );
    assert_eq!(
        store.projection_status("rules", &root).unwrap(),
        tendi_core::storage::ProjectionStatus::Fresh
    );
    run_method_ok(
        &daemon,
        "skills_backup_pull",
        json!({
            "target": "shared", "scope": "project", "confirmed": true, "revision": preview["revision"],
        }),
    );
    assert!(!target.exists());
    assert_ne!(
        store.projection_status("rules", &root).unwrap(),
        tendi_core::storage::ProjectionStatus::Fresh
    );
    fs::remove_dir_all(target.parent().unwrap()).unwrap();
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

fn hold_database_write_lock(daemon: &Daemon) -> (mpsc::Sender<()>, thread::JoinHandle<()>) {
    let store = test_store(&daemon);
    let (acquired_tx, acquired_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder = thread::spawn(move || {
        let conn = rusqlite::Connection::open(store.path()).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        acquired_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        conn.execute_batch("COMMIT").unwrap();
    });
    acquired_rx.recv().unwrap();
    (release_tx, holder)
}

#[test]
fn skill_file_round_trip_and_conflict_are_protocol_errors() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");
    assert!(listed[0]["paths"][0]["locationId"].as_str().is_some());
    let skill_path = root
        .join(".agents/skills/demo")
        .to_string_lossy()
        .to_string();
    let _files = run_method_ok(
        &daemon,
        "skill_files",
        json!({ "skillName": "demo", "skillPath": skill_path }),
    );
    let read = run_method_ok(
        &daemon,
        "skill_file_read",
        json!({ "skillName": "demo", "skillPath": root.join(".agents/skills/demo").to_string_lossy(), "relativePath": "SKILL.md" }),
    );
    let sha = read["sha256"].as_str().unwrap().to_string();
    let saved = run_method_ok(
        &daemon,
        "skill_file_save",
        json!({ "skillId": demo_id.clone(), "relativePath": "SKILL.md", "expectedSha256": sha, "content": "updated" }),
    );
    assert!(saved["content"].is_null());
    assert!(saved["skills"].is_array());
    assert_eq!(saved["sha256"].as_str().unwrap().len(), 64);
    let notes = run_method_ok(
        &daemon,
        "skill_file_create",
        json!({ "skillId": demo_id.clone(), "relativePath": "notes.md" }),
    );
    assert!(notes["files"].is_array());
    assert!(notes["content"].is_null());
    assert!(notes["skills"].is_null());
    let conflict = run_method(
            &daemon,
            "skill_file_save",
            json!({ "skillId": demo_id, "relativePath": "SKILL.md", "expectedSha256": "stale", "content": "bad" }),
        )
            .expect_err("stale skill file save should conflict");
    assert_eq!(conflict.code, "CONFLICT");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn local_skill_creation_refreshes_provider_projections_and_supports_editing() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let _ = run_method_ok(&daemon, "skills_list", json!({}));
    for target in ["shared", "codex", "claude-code", "cursor"] {
        let name = format!(
            "local-{target}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let description = "Use for \"local\": tasks\nwith multiple lines.";
        let args = json!({ "name": name, "description": description, "target": target });
        let created = run_method_ok(&daemon, "skills_create", args.clone());
        assert_eq!(created["updated"].as_array().unwrap().len(), 1);
        let skill = &created["updated"][0];
        assert_eq!(skill["name"], name);
        assert_eq!(skill["description"], description);
        assert_eq!(skill["paths"][0]["source_kind"], "local");
        assert_eq!(skill["paths"][0]["scope"], "global");
        assert_eq!(skill["is_system"], false);
        let id = skill["id"].as_str().unwrap();
        let path = skill["paths"][0]["path"].as_str().unwrap();
        let content = fs::read_to_string(Path::new(path).join("SKILL.md")).unwrap();
        assert!(run_method(&daemon, "skills_create", args).is_err());
        assert_eq!(
            fs::read_to_string(Path::new(path).join("SKILL.md")).unwrap(),
            content
        );

        let listed = run_method_ok(&daemon, "skills_list", json!({}));
        assert!(listed.as_array().unwrap().iter().any(|row| row["id"] == id));
        let read = run_method_ok(
            &daemon,
            "skill_file_read",
            json!({
                "skillName": name, "skillPath": path, "relativePath": "SKILL.md",
            }),
        );
        let edited = format!("{content}\nFollow these local instructions.\n");
        let saved = run_method_ok(
            &daemon,
            "skill_file_save",
            json!({
                "skillId": id, "relativePath": "SKILL.md", "expectedSha256": read["sha256"], "content": edited,
            }),
        );
        assert!(
            saved["skills"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == id)
        );
        assert_eq!(
            fs::read_to_string(Path::new(path).join("SKILL.md")).unwrap(),
            edited
        );
        fs::remove_dir_all(path).unwrap();
    }
    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn skill_file_reads_refresh_when_selected_skill_is_added_after_listing() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let added_skill = root.join(".agents/skills/added");
    fs::create_dir_all(&added_skill).unwrap();
    fs::write(
        added_skill.join("SKILL.md"),
        "---\nname: added\ndescription: Added\n---\n\n# Added\n",
    )
    .unwrap();
    let files = run_method_ok(
        &daemon,
        "skill_files",
        json!({ "skillName": "added", "skillPath": added_skill.to_string_lossy() }),
    );
    assert!(
        files
            .as_array()
            .is_some_and(|files| { files.iter().any(|file| file["relative_path"] == "SKILL.md") }),
        "unexpected files response: {files}"
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_file_changes_emit_a_runtime_event() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));
    let subscription = daemon.subscribe_events();
    let skill_file = root.join(".agents/skills/demo/SKILL.md");
    fs::write(
        &skill_file,
        "---\nname: demo\ndescription: Changed\n---\n\n# Changed\n",
    )
    .unwrap();

    let event = subscription
        .recv_timeout(Duration::from_secs(3))
        .expect("skill file change should emit a runtime event");
    assert_eq!(event.event, SKILL_CHANGED_EVENT);
    let skill_dir = skill_file.parent().unwrap();
    let canonical_skill_dir = skill_dir.canonicalize().unwrap();
    assert!(
        event.payload["paths"].as_array().is_some_and(|paths| {
            paths.iter().filter_map(|path| path.as_str()).any(|path| {
                Path::new(path).canonicalize().is_ok_and(|path| {
                    path.starts_with(&canonical_skill_dir) || canonical_skill_dir.starts_with(&path)
                })
            })
        }),
        "unexpected skill change paths: {}",
        event.payload["paths"]
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_watch_coalesces_file_events_into_one_notification() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let subscription = daemon.subscribe_events();
    let (sender, receiver) = mpsc::channel();
    let watcher_daemon = daemon.clone();
    let watcher = thread::spawn(move || skill_watch_loop(watcher_daemon, receiver));
    let skill_dir = root.join(".agents/skills/demo");
    let first = skill_dir.join("SKILL.md");
    let second = skill_dir.join("reference.md");
    sender
        .send(Ok(
            Event::new(notify::EventKind::Any).add_path(first.clone())
        ))
        .unwrap();
    sender
        .send(Ok(
            Event::new(notify::EventKind::Any).add_path(second.clone())
        ))
        .unwrap();

    let event = subscription.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(event.event, SKILL_CHANGED_EVENT);
    let paths = event.payload["paths"].as_array().unwrap();
    assert!(
        paths
            .iter()
            .any(|path| path.as_str() == Some(first.to_str().unwrap()))
    );
    assert!(
        paths
            .iter()
            .any(|path| path.as_str() == Some(second.to_str().unwrap()))
    );
    assert!(
        subscription
            .recv_timeout(Duration::from_millis(300))
            .is_err()
    );

    drop(sender);
    watcher.join().unwrap();
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn direct_reads_do_not_wait_for_database_write_lock() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");
    let requests = [
        ("settings_get", json!({})),
        ("skill_session_links", json!({ "skillId": demo_id.clone() })),
        ("skills_targets", json!({})),
        (
            "skill_files",
            json!({
                "skillName": "demo",
                "skillPath": root.join(".agents/skills/demo").to_string_lossy(),
            }),
        ),
        (
            "skill_file_read",
            json!({
                "skillName": "demo",
                "skillPath": root.join(".agents/skills/demo").to_string_lossy(),
                "relativePath": "SKILL.md",
            }),
        ),
    ];
    for (method, params) in &requests {
        let response = run_method(&daemon, method, params.clone());
        assert!(response.is_ok(), "warm-up response: {response:?}");
    }
    let (release_tx, holder) = hold_database_write_lock(&daemon);

    for (method, params) in requests {
        let request_daemon = daemon.clone();
        let (response_tx, response_rx) = mpsc::channel();
        let request_thread = thread::spawn(move || {
            response_tx
                .send(run_method(&request_daemon, method, params))
                .unwrap();
        });
        let response = response_rx.recv_timeout(Duration::from_secs(5));
        request_thread.join().unwrap();
        let response = response.unwrap_or_else(|error| {
            panic!("request {method} waited for the database authority: {error}")
        });
        assert!(response.is_ok(), "response: {response:?}");
    }

    release_tx.send(()).unwrap();
    holder.join().unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn http_connections_join_when_daemon_shuts_down() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server_daemon = daemon.clone();
    let server = thread::spawn(move || run_http(server_daemon, listener, None));

    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.contains("\"ok\":true"));
    assert!(response.contains(&format!(
        "\"contractFingerprint\":\"{}\"",
        runtime_schema::RUNTIME_CONTRACT_FINGERPRINT
    )));

    daemon.shutdown();
    server.join().unwrap().unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn accepted_http_connections_switch_back_to_blocking_mode() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server_daemon = daemon.clone();
    let server = thread::spawn(move || run_http(server_daemon, listener, None));

    let mut stream = TcpStream::connect(address).unwrap();
    stream.write_all(b"GET /health HTTP/1.1\r\n").unwrap();
    thread::sleep(Duration::from_millis(50));
    stream
        .write_all(b"Host: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();

    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.contains("\"ok\":true"));

    daemon.shutdown();
    server.join().unwrap().unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn http_response_writes_all_bytes_after_short_writes() {
    let body = "x".repeat(1024 * 1024);
    let mut writer = ShortWriter {
        bytes: Vec::new(),
        max_write: 3,
    };

    write_http(&mut writer, 200, &body).unwrap();

    let response = String::from_utf8(writer.bytes).unwrap();
    assert!(response.ends_with(&body));
    assert!(response.contains(&format!("content-length: {}", body.len())));
}

#[test]
fn skill_update_preview_ignores_unrelated_skill_changes() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let unrelated_skill_file = root.join(".agents/skills/.system/unrelated/SKILL.md");
    let unrelated_user_skill_file = root.join(".agents/skills/unrelated-user/SKILL.md");
    fs::create_dir_all(unrelated_skill_file.parent().unwrap()).unwrap();
    fs::create_dir_all(unrelated_user_skill_file.parent().unwrap()).unwrap();
    fs::write(
        &unrelated_skill_file,
        "---\nname: unrelated\ndescription: Unrelated system skill\n---\n\n# Unrelated\n",
    )
    .unwrap();
    fs::write(
        &unrelated_user_skill_file,
        "---\nname: unrelated-user\ndescription: Unrelated user skill\n---\n\n# Unrelated user\n",
    )
    .unwrap();
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");

    fs::write(
        &unrelated_skill_file,
        "---\nname: unrelated\ndescription: Externally updated system skill\n---\n\n# Unrelated\n",
    )
    .unwrap();
    fs::write(
            &unrelated_user_skill_file,
            "---\nname: unrelated-user\ndescription: Externally updated user skill\n---\n\n# Unrelated user\n",
        )
        .unwrap();
    let preview = run_method_ok(
        &daemon,
        "skills_update_many",
        json!({ "skillIds": [demo_id.clone()], "dryRun": true }),
    );

    assert_eq!(preview["canApply"], false);
    assert!(preview["previewId"].is_null());
    let apply = run_method(
        &daemon,
        "skills_update_many",
        json!({ "skillIds": [demo_id], "dryRun": false }),
    )
    .expect_err("unrelated skill changes should conflict");
    assert_eq!(apply.code, "CONFLICT");
    let store = test_store(&daemon);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut unrelated_skills_refreshed = false;
    while Instant::now() < deadline {
        if let Some(scan) = store.list_skills_for_workspace(&root).unwrap() {
            let system_skill_updated = scan.skills.iter().any(|skill| {
                skill.name == "unrelated"
                    && skill.description.as_deref() == Some("Externally updated system skill")
            });
            let user_skill_updated = scan.skills.iter().any(|skill| {
                skill.name == "unrelated-user"
                    && skill.description.as_deref() == Some("Externally updated user skill")
            });
            if system_skill_updated && user_skill_updated {
                unrelated_skills_refreshed = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        unrelated_skills_refreshed,
        "external changes should refresh unrelated skill metadata"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_update_preview_refreshes_when_selected_skill_changes() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let selected_skill_file = root.join(".agents/skills/demo/SKILL.md");
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");

    fs::write(
        &selected_skill_file,
        "---\nname: demo\ndescription: Selected skill changed\n---\n\n# Demo\n",
    )
    .unwrap();
    let preview = run_method_ok(
        &daemon,
        "skills_update_many",
        json!({ "skillIds": [demo_id.clone()], "dryRun": true }),
    );
    assert_eq!(preview["applied"], false);

    let store = test_store(&daemon);
    let mut refreshed_description = None;
    for _ in 0..100 {
        if let Some(scan) = store.list_skills_for_workspace(&root).unwrap() {
            refreshed_description = scan
                .skills
                .iter()
                .find(|skill| tendi_core::skills::skill_matches_id(skill, &demo_id))
                .and_then(|skill| skill.description.clone());
            if refreshed_description.as_deref() == Some("Selected skill changed") {
                break;
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        refreshed_description.as_deref(),
        Some("Selected skill changed"),
        "preview should refresh the cached selected skill after its source changes"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_delete_many_applies_without_a_preview() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let skill_dir = root.join(".agents/skills/demo");
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");

    let response = run_method_ok(
        &daemon,
        "skills_delete_many",
        json!({ "skillIds": [demo_id.clone()] }),
    );
    assert!(!skill_dir.exists());
    assert_eq!(response["deleted"], json!([demo_id]));
    assert!(response["skills"].is_null());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_delete_many_refreshes_stale_projection_before_mutation() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let added_skill = root.join(".agents/skills/added");
    fs::create_dir_all(&added_skill).unwrap();
    fs::write(
        added_skill.join("SKILL.md"),
        "---\nname: added\ndescription: Added\n---\n\n# Added\n",
    )
    .unwrap();
    let added_id = format!(
        "skill@path:{}",
        added_skill.canonicalize().unwrap().display()
    );

    let response = run_method_ok(
        &daemon,
        "skills_delete_many",
        json!({ "skillIds": [added_id.clone()] }),
    );

    assert!(!added_skill.exists());
    assert_eq!(response["deleted"], json!([added_id]));
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rule_file_delete_many_refreshes_the_projection() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace().canonicalize().unwrap();
    let rule_path = root.join("AGENTS.md");
    fs::write(&rule_path, "delete me").expect("write rule");
    #[cfg(unix)]
    let delete_path = {
        let alias = root.join("GEMINI.md");
        std::os::unix::fs::symlink(&rule_path, &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let delete_path = rule_path.clone();
    let daemon = test_daemon(root.clone());
    daemon.rules_projection().unwrap();

    let listed = run_method_ok(&daemon, "rules_list_grouped", json!({}));
    let record = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["resolved_path"] == json!(rule_path))
        .unwrap();
    assert!(
        record["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|source| source["path"] == json!(delete_path))
    );
    let legacy = run_method_ok(&daemon, "rules_list", json!({}));
    let legacy_rows = legacy.as_array().unwrap();
    for path in [&rule_path, &delete_path] {
        let mut rows = legacy_rows.iter().filter(|row| row["path"] == json!(path));
        let row = rows
            .next()
            .expect("legacy rule list contains each source path");
        assert!(rows.next().is_none());
        assert!(row["agents"].is_array());
        assert!(row["order"].is_u64());
        assert_eq!(row["sha256"], record["sha256"]);
        assert!(row.get("sources").is_none());
    }

    let response = run_method_ok(
        &daemon,
        "rule_file_delete_many",
        json!({ "paths": [delete_path] }),
    );
    assert!(!delete_path.exists());
    assert_eq!(response["deleted"], json!([delete_path]));

    let legacy_after = run_method_ok(&daemon, "rules_list", json!({}));
    assert!(
        legacy_after
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["path"] != json!(delete_path))
    );
    let listed_after = run_method_ok(&daemon, "rules_list_grouped", json!({}));
    let remaining = listed_after.as_array().unwrap();
    assert!(remaining.iter().all(|rule| {
        rule["sources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|source| source["path"] != json!(delete_path))
    }));
    #[cfg(unix)]
    {
        assert!(rule_path.exists());
        assert!(
            remaining
                .iter()
                .any(|rule| rule["resolved_path"] == json!(rule_path))
        );
    }
    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn skill_distribution_moves_multiple_skills_in_one_preview() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let second = root.join(".agents/skills/second");
    fs::create_dir_all(&second).unwrap();
    fs::write(
        second.join("SKILL.md"),
        "---\nname: second\ndescription: Second\n---\n\n# Second\n",
    )
    .unwrap();
    let first_source = root.join(".agents/skills/demo");
    let second_source = second.clone();
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));
    let preview = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [first_source, second_source],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "dryRun": true
        }),
    );
    assert_eq!(preview["plans"].as_array().unwrap().len(), 2);
    let preview_id = preview["previewId"].as_str().unwrap();

    let applied = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [root.join(".agents/skills/demo"), second],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "previewId": preview_id,
                "dryRun": false
        }),
    );
    assert_eq!(applied["results"].as_array().unwrap().len(), 2);
    assert!(!root.join(".agents/skills/demo").exists());
    assert!(!root.join(".agents/skills/second").exists());
    assert!(root.join(".claude/skills/demo/SKILL.md").is_file());
    assert!(root.join(".claude/skills/second/SKILL.md").is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_distribution_moves_once_and_links_additional_targets() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join(".agents/skills/demo");
    let codex = root.join(".codex/skills/demo");
    let cursor = root.join(".cursor/skills/demo");
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let applied = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
            "sourcePaths": [source.clone()],
            "targets": ["codex", "cursor"],
            "scope": "project",
            "mode": "move",
            "dryRun": false
        }),
    );

    assert_eq!(applied["results"].as_array().unwrap().len(), 2);
    assert!(!source.exists());
    assert!(codex.join("SKILL.md").is_file());
    assert!(
        !fs::symlink_metadata(&codex)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(cursor.join("SKILL.md").is_file());
    assert!(
        fs::symlink_metadata(&cursor)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        cursor.canonicalize().unwrap(),
        codex.canonicalize().unwrap()
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_distribution_applies_without_preview() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join(".agents/skills/demo");
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let applied = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "dryRun": false
        }),
    );

    assert_eq!(applied["plans"][0]["mode"], "move");
    assert!(!source.exists());
    assert!(root.join(".claude/skills/demo/SKILL.md").is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_remove_locations_deletes_only_selected_target() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join(".agents/skills/demo");
    let target = root.join(".claude/skills/demo");
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let distributed = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "copy",
                "dryRun": false
        }),
    );
    assert!(source.exists());
    assert!(target.exists());
    assert!(
        distributed["updated"]
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill["name"] == "demo"),
        "distribution response did not include demo: {distributed}"
    );
    let target_path = target.to_string_lossy();
    let target_id = distributed["updated"]
        .as_array()
        .and_then(|skills| {
            skills.iter().find(|skill| {
                skill["paths"].as_array().is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|path| path["path"].as_str() == Some(target_path.as_ref()))
                })
            })
        })
        .and_then(|skill| skill["id"].as_str())
        .expect("distribution should expose the target installation id")
        .to_string();
    let removed = run_method_ok(
        &daemon,
        "skills_remove_locations",
        json!({
                "skillIds": [target_id],
                "targets": ["claude-code"],
                "scope": "project"
        }),
    );
    assert!(source.exists());
    assert!(!target.exists(), "remove response: {removed}");
    assert_eq!(removed["plan"]["targets"].as_array().unwrap().len(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_remove_locations_rehomes_canonical_installation() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join(".agents/skills/demo");
    let codex = root.join(".codex/skills/demo");
    let cursor = root.join(".cursor/skills/demo");
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
            "sourcePaths": [source.clone()],
            "targets": ["codex", "cursor"],
            "scope": "project",
            "mode": "symlink",
            "dryRun": false
        }),
    );
    assert!(source.join("SKILL.md").is_file());
    assert!(
        fs::symlink_metadata(&codex)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        fs::symlink_metadata(&cursor)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let skill_id = listed_skill_id(&listed, "demo");
    let removed = run_method_ok(
        &daemon,
        "skills_remove_locations",
        json!({
            "skillIds": [skill_id],
            "targets": ["shared"],
            "scope": "project"
        }),
    );

    assert!(!source.exists(), "remove response: {removed}");
    assert!(codex.join("SKILL.md").is_file());
    assert!(
        !fs::symlink_metadata(&codex)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(cursor.join("SKILL.md").is_file());
    assert!(
        fs::symlink_metadata(&cursor)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        cursor.canonicalize().unwrap(),
        codex.canonicalize().unwrap()
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn wrapper_syncs_child_content_location_and_deletion() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let child_dir = root.join(".agents/skills/child");
    let wrapper_dir = root.join(".agents/skills/wrapper");
    fs::create_dir_all(&child_dir).unwrap();
    fs::create_dir_all(&wrapper_dir).unwrap();
    fs::write(
        child_dir.join("SKILL.md"),
        "---\nname: child\ndescription: Original child\n---\n\n# Child\n",
    )
    .unwrap();
    fs::write(
            wrapper_dir.join("SKILL.md"),
            format!(
                "---\nname: wrapper\ndescription: Wrapper\n---\n\n# Wrapper\n\n## Route\n\n- [`child`](<{}>): Original child\n",
                child_dir.join("SKILL.md").display()
            ),
        )
        .unwrap();

    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let wrapper = listed
        .as_array()
        .and_then(|skills| skills.iter().find(|skill| skill["name"] == "wrapper"))
        .expect("wrapper should be listed");
    assert_eq!(wrapper["is_wrapper"], json!(true));
    let child_id = listed_skill_id(&listed, "child");
    let read = run_method_ok(
        &daemon,
        "skill_file_read",
        json!({
            "skillName": "child",
            "skillPath": child_dir.to_string_lossy(),
            "relativePath": "SKILL.md",
        }),
    );
    run_method_ok(
        &daemon,
        "skill_file_save",
        json!({
            "skillId": child_id,
            "relativePath": "SKILL.md",
            "expectedSha256": read["sha256"],
            "content": "---\nname: child\ndescription: Updated child\n---\n\n# Child\n"
        }),
    );
    let wrapper_file = wrapper_dir.join("SKILL.md");
    let wrapper_after_save = fs::read_to_string(&wrapper_file).unwrap();
    assert!(wrapper_after_save.contains("Updated child"));

    let distributed = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
            "sourcePaths": [child_dir.clone()],
            "target": "claude-code",
            "scope": "project",
            "mode": "move",
            "dryRun": false
        }),
    );
    let target_dir = root.join(".claude/skills/child");
    assert!(!child_dir.exists());
    assert!(target_dir.join("SKILL.md").is_file());
    let target_path = target_dir.to_string_lossy();
    let target_id = distributed["updated"]
        .as_array()
        .and_then(|skills| {
            skills.iter().find(|skill| {
                skill["paths"].as_array().is_some_and(|paths| {
                    paths
                        .iter()
                        .any(|path| path["path"].as_str() == Some(target_path.as_ref()))
                })
            })
        })
        .and_then(|skill| skill["id"].as_str())
        .expect("distribution should expose the moved child installation id")
        .to_string();
    let wrapper_after_move = fs::read_to_string(&wrapper_file).unwrap();
    assert!(
        wrapper_after_move.contains(&target_dir.join("SKILL.md").display().to_string()),
        "wrapper after move: {wrapper_after_move}"
    );
    assert!(!wrapper_after_move.contains(&child_dir.join("SKILL.md").display().to_string()));
    assert!(wrapper_after_move.contains("Updated child"));

    run_method_ok(
        &daemon,
        "skills_remove_locations",
        json!({
            "skillIds": [target_id],
            "targets": ["claude-code"],
            "scope": "project"
        }),
    );
    assert!(!target_dir.exists());
    let wrapper_after_delete = fs::read_to_string(wrapper_file).unwrap();
    assert!(!wrapper_after_delete.contains("[`child`]"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_distribution_allows_mode_change_after_preview() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let source = root.join(".agents/skills/demo");
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let preview = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "symlink",
                "dryRun": true
        }),
    );
    let preview_id = preview["previewId"].as_str().unwrap();

    let applied = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "previewId": preview_id,
                "dryRun": false
        }),
    );
    assert_eq!(applied["plans"][0]["mode"], "move");
    assert!(!source.exists());
    assert!(root.join(".claude/skills/demo/SKILL.md").is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_distribution_allows_same_path_alongside_moved_skill() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let same_path = root.join(".claude/skills/demo");
    fs::create_dir_all(&same_path).unwrap();
    fs::write(
        same_path.join("SKILL.md"),
        "---\nname: demo\ndescription: Demo\n---\n\n# Demo\n",
    )
    .unwrap();
    let moved_source = root.join(".agents/skills/second");
    fs::create_dir_all(&moved_source).unwrap();
    fs::write(
        moved_source.join("SKILL.md"),
        "---\nname: second\ndescription: Second\n---\n\n# Second\n",
    )
    .unwrap();
    let daemon = test_daemon(root.clone());
    let _listed = run_method_ok(&daemon, "skills_list", json!({}));

    let preview = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [same_path.clone(), moved_source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "dryRun": true
        }),
    );
    let plans = preview["plans"].as_array().unwrap();
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0]["status"], "already-at-destination");
    assert_eq!(plans[1]["status"], "ready");
    let preview_id = preview["previewId"].as_str().unwrap();

    let _applied = run_method_ok(
        &daemon,
        "skills_distribute",
        json!({
                "sourcePaths": [same_path.clone(), moved_source.clone()],
                "target": "claude-code",
                "scope": "project",
                "mode": "move",
                "previewId": preview_id,
                "dryRun": false
        }),
    );
    assert!(!moved_source.exists());
    assert!(same_path.join("SKILL.md").is_file());
    assert!(root.join(".claude/skills/second/SKILL.md").is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_mutations_refresh_the_projection_without_a_full_rescan() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let skill_dir = root.join(".agents/skills/demo");
    let daemon = test_daemon(root.clone());
    let listed = run_method_ok(&daemon, "skills_list", json!({}));
    let demo_id = listed_skill_id(&listed, "demo");

    let _visibility = run_method_ok(
        &daemon,
        "skills_set",
        json!({ "skillIds": [demo_id], "visibility": "manual" }),
    );
    let store = test_store(&daemon);
    let visibility = store
        .skill_visibilities_for_workspace(&root)
        .unwrap()
        .get(&skill_dir.canonicalize().unwrap())
        .copied();
    assert_eq!(visibility, Some(tendi_core::SkillVisibility::Manual));
    assert!(
        fs::read_to_string(skill_dir.join("SKILL.md"))
            .unwrap()
            .contains("disable-model-invocation: true")
    );
    assert!(
        fs::read_to_string(skill_dir.join("agents/openai.yaml"))
            .unwrap()
            .contains("allow_implicit_invocation: false")
    );

    let _folder = run_method_ok(
        &daemon,
        "skill_folder_create",
        json!({ "skillId": demo_id.clone(), "relativePath": "references" }),
    );
    let _file = run_method_ok(
        &daemon,
        "skill_file_create",
        json!({ "skillId": demo_id.clone(), "relativePath": "references/notes.md" }),
    );
    let _renamed = run_method_ok(
        &daemon,
        "skill_path_rename",
        json!({
                "skillId": demo_id.clone(),
                "fromRelativePath": "references/notes.md",
                "toRelativePath": "references/renamed.md"
        }),
    );
    let _deleted = run_method_ok(
        &daemon,
        "skill_path_delete",
        json!({ "skillId": demo_id, "relativePath": "references/renamed.md" }),
    );
    assert!(!skill_dir.join("references/renamed.md").exists());

    let _ = fs::remove_dir_all(root);
}

#[test]
fn mcp_toggle_updates_selected_cached_row_without_full_rescan() {
    let path = PathBuf::from("/tmp/tendi-mcp-config.json");
    let other_path = PathBuf::from("/tmp/tendi-other-mcp-config.json");
    let mut scan = tendi_core::mcp::McpScan {
        servers: vec![
            tendi_core::mcp::McpServerRecord {
                agent: tendi_core::AgentKind::Claude,
                name: "demo".to_string(),
                scope: "global".to_string(),
                transport: "stdio".to_string(),
                enabled: true,
                status: "configured".to_string(),
                path: path.clone(),
                trust_hash: "old-demo".to_string(),
                probe_cache_version: tendi_core::mcp::MCP_PROBE_CACHE_VERSION,
                probe_state: tendi_core::mcp::McpProbeState::Unknown,
                server_path: Vec::new(),
                read_only_reason: None,
                server_name: None,
                server_title: None,
                server_version: None,
                server_description: None,
                server_website_url: None,
                probe_error: None,
                icons: Vec::new(),
                tools: Vec::new(),
            },
            tendi_core::mcp::McpServerRecord {
                agent: tendi_core::AgentKind::Claude,
                name: "other".to_string(),
                scope: "global".to_string(),
                transport: "stdio".to_string(),
                enabled: true,
                status: "configured".to_string(),
                path: other_path,
                trust_hash: "old-other".to_string(),
                probe_cache_version: tendi_core::mcp::MCP_PROBE_CACHE_VERSION,
                probe_state: tendi_core::mcp::McpProbeState::Unknown,
                server_path: Vec::new(),
                read_only_reason: None,
                server_name: None,
                server_title: None,
                server_version: None,
                server_description: None,
                server_website_url: None,
                probe_error: None,
                icons: Vec::new(),
                tools: Vec::new(),
            },
        ],
        warnings: Vec::new(),
    };
    let request = tendi_core::mcp::McpSetEnabledRequest {
        agent: tendi_core::AgentKind::Claude,
        path,
        expected_trust_hash: "old-demo".to_string(),
        name: "demo".to_string(),
        enabled: false,
        server_path: Vec::new(),
    };

    update_mcp_projection_for_toggle(&mut scan, &request, "new-demo".to_string()).unwrap();

    assert_eq!(scan.servers[0].status, "disabled");
    assert!(!scan.servers[0].enabled);
    assert_eq!(scan.servers[0].trust_hash, "new-demo");
    assert_eq!(scan.servers[1].status, "configured");
    assert!(scan.servers[1].enabled);
    assert_eq!(scan.servers[1].trust_hash, "old-other");
}

#[test]
fn unknown_method_is_explicit() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let daemon = test_daemon(temp_workspace());
    let error =
        run_method(&daemon, "not_implemented", json!({})).expect_err("unknown command should fail");
    assert_eq!(error.code, "METHOD_NOT_FOUND");
}

#[test]
fn event_subscription_preserves_shared_envelope() {
    let hub = EventHub {
        next_id: Arc::new(AtomicU64::new(0)),
        state: Arc::new(Mutex::new(EventHubState::default())),
    };
    let subscription = hub.subscribe();
    hub.publish_with_metadata(
        "analytics://revision",
        json!({ "scopeKey": "test", "revision": 42 }),
        None,
        None,
        None,
        None,
        None,
        None,
    );
    let event = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("event should be delivered");
    assert_eq!(event.id, 1);
    assert_eq!(event.event, "analytics://revision");
    assert_eq!(event.payload["revision"], 42);
}

#[test]
fn event_subscription_replays_events_after_last_event_id() {
    let hub = EventHub {
        next_id: Arc::new(AtomicU64::new(0)),
        state: Arc::new(Mutex::new(EventHubState::default())),
    };
    hub.publish_with_metadata(
        "analytics://revision",
        json!({ "scopeKey": "test", "revision": 1 }),
        None,
        None,
        None,
        None,
        None,
        None,
    );
    hub.publish_with_metadata(
        "analytics://revision",
        json!({ "scopeKey": "test", "revision": 2 }),
        None,
        None,
        None,
        None,
        None,
        None,
    );

    let subscription = hub.subscribe_from(Some(1));
    let event = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("the missed event should be replayed");
    assert_eq!(event.id, 2);
    assert_eq!(event.payload["revision"], 2);
    assert!(matches!(
        subscription.recv_timeout(Duration::from_millis(20)),
        Err(RecvTimeoutError::Timeout)
    ));
}

#[test]
fn projection_refresh_event_carries_domain_metadata() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let subscription = daemon.subscribe_events();
    daemon.emit_event(
        PROJECTION_CHANGED_EVENT,
        runtime_event(
            PROJECTION_CHANGED_EVENT,
            json!({ "domain": "rules", "error": Value::Null }),
        ),
    );

    let event = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("projection refresh event should be delivered");
    assert_eq!(event.event, PROJECTION_CHANGED_EVENT);
    assert_eq!(event.domain.as_deref(), Some("rules"));
    assert_eq!(event.payload["domain"], "rules");
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn session_watch_retry_state_keeps_dirty_paths_until_success() {
    let (watch_tx, _watch_rx) = mpsc::channel();
    let (analytics_tx, _analytics_rx) = mpsc::channel();
    let runtime = SessionRuntime {
        generation: AtomicU64::new(0),
        scan_running: AtomicBool::new(false),
        watch_revision: AtomicU64::new(0),
        completed_revision: AtomicU64::new(0),
        watcher: Mutex::new(SessionWatcherState::default()),
        retry: Mutex::new(SessionWatchRetryState::default()),
        watch_tx,
        analytics_tx,
    };
    let path = PathBuf::from("/tmp/tendi-session-watch-retry.jsonl");

    schedule_session_watch_retry(&runtime, std::slice::from_ref(&path));
    {
        let retry = runtime.retry.lock().unwrap();
        assert!(retry.paths.contains(&path));
        assert_eq!(retry.delay, SESSION_WATCH_RETRY_INITIAL * 2);
    }

    runtime.retry.lock().unwrap().retry_at = Some(Instant::now());
    assert_eq!(
        take_due_session_watch_retries(&runtime),
        Some(vec![path.clone()])
    );
    complete_session_watch_paths(&runtime, std::slice::from_ref(&path));

    let retry = runtime.retry.lock().unwrap();
    assert!(retry.paths.is_empty());
    assert!(retry.retry_at.is_none());
    assert_eq!(retry.delay, SESSION_WATCH_RETRY_INITIAL);
}

#[test]
fn live_session_watch_preview_includes_assistant_reply() {
    let root = temp_workspace();
    let path = root.join("rollout-12345678-1234-1234-1234-123456789012.jsonl");
    fs::write(
            &path,
            [
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Question"}]}}"#,
                r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Answer"}]}}"#,
            ]
            .join("\n"),
        )
        .unwrap();

    let sessions = live_session_watch_previews(
        std::slice::from_ref(&path),
        &tendi_core::sessions::SessionScanCache::default(),
    );

    assert_eq!(sessions.len(), 1);
    assert_eq!(
        sessions[0].last_assistant_message.as_deref(),
        Some("Answer")
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn analytics_refresh_completes_while_session_lane_is_blocked() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let scope_key = daemon_scope_key(&daemon).unwrap();
    let warmed = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(warmed.is_object());
    let subscription = daemon.subscribe_events();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    daemon
        .state
        .session_operations
        .submit(
            tendi_core::OperationId::new("test-session-blocker")
                .expect("test operation id is valid"),
            move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            },
        )
        .unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("session lane blocker should start");

    let analytics_daemon = daemon.clone();
    let analytics_scope = scope_key.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let analytics = thread::spawn(move || {
        let result =
            refresh_session_analytics_serialized(&analytics_daemon, "test", &analytics_scope, &[]);
        done_tx.send(result).unwrap();
    });
    let progress = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("analytics refresh should start before waiting on its lane");
    assert_eq!(progress.event, ANALYTICS_PROGRESS_EVENT);

    let completed_before_session_release = done_rx.recv_timeout(Duration::from_secs(10));
    release_tx.send(()).unwrap();
    analytics.join().unwrap();
    let report = completed_before_session_release
        .expect("analytics should complete while session lane is blocked")
        .expect("analytics refresh should succeed");
    assert_eq!(report.total, 0);
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn analytics_refresh_publishes_committed_batches_before_completion() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let scope = daemon_scope_key(&daemon).unwrap();
    let sessions = (0..65).map(|index| {
        let path = root.join(format!("analytics-{index}.jsonl"));
        fs::write(&path, "{\"timestamp\":\"2026-09-29T01:00:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n").unwrap();
        tendi_core::SessionRecord {
            id: format!("analytics-{index}"),
            agent: tendi_core::AgentKind::Codex,
            title: None,
            project: None,
            repository: None,
            repository_url: None,
            logical_project_id: None,
            logical_project_name: None,
            path,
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
            archived: None,
            archive_supported: false,
            resumable: true,
            token_usage: None,
        }
    }).collect::<Vec<_>>();
    let events = daemon.subscribe_events();
    let (report, final_revision) =
        refresh_session_analytics_serialized_with_revision(&daemon, "test", &scope, &sessions)
            .unwrap();
    let partial_revisions =
        std::iter::from_fn(|| events.recv_timeout(Duration::from_millis(1)).ok())
            .filter(|event| event.event == ANALYTICS_REVISION_EVENT)
            .filter_map(|event| event.payload["revision"].as_u64())
            .collect::<Vec<_>>();
    assert_eq!(report.parsed, 65);
    assert_eq!(partial_revisions.len(), 1);
    assert!(partial_revisions[0] < final_revision);
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn foreground_rpc_runs_while_analytics_lane_is_blocked() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let scope_key = daemon_scope_key(&daemon).unwrap();
    let subscription = daemon.subscribe_events();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    daemon
        .state
        .analytics_operations
        .submit(
            tendi_core::OperationId::new("test-analytics-blocker")
                .expect("test operation id is valid"),
            move || {
                started_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            },
        )
        .unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("analytics lane blocker should start");

    let analytics_daemon = daemon.clone();
    let analytics_scope = scope_key.clone();
    let (done_tx, done_rx) = mpsc::channel();
    let analytics = thread::spawn(move || {
        let result =
            refresh_session_analytics_serialized(&analytics_daemon, "test", &analytics_scope, &[]);
        done_tx.send(result).unwrap();
    });
    let progress = subscription
        .recv_timeout(Duration::from_secs(1))
        .expect("analytics refresh should start before waiting on its lane");
    assert_eq!(progress.event, ANALYTICS_PROGRESS_EVENT);

    let foreground = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(foreground.is_object());

    release_tx.send(()).unwrap();
    let report = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("analytics refresh should finish after release")
        .expect("analytics refresh should complete");
    analytics.join().unwrap();
    assert_eq!(report.total, 0);

    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn foreground_rpc_runs_while_maintenance_lane_is_blocked() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let warmed = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(warmed.is_object());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    daemon
        .state
        .requests
        .submit(
            tendi_core::OperationId::new("test-maintenance-blocker")
                .expect("test operation id is valid"),
            request_scheduler::Step::acquire(
                request_scheduler::Workload::ExternalIo,
                Vec::new(),
                move || {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(request_scheduler::Step::Complete(()))
                },
            ),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("maintenance lane blocker should start");

    let foreground = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(foreground.is_object());

    release_tx.send(()).unwrap();
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn projection_read_does_not_block_foreground_rpc() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());
    let warmed = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(warmed.is_object());
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    daemon
        .state
        .requests
        .submit(
            tendi_core::OperationId::new("test-projection-blocker")
                .expect("test operation id is valid"),
            request_scheduler::Step::acquire(
                request_scheduler::Workload::Compute,
                Vec::new(),
                move || {
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok(request_scheduler::Step::Complete(()))
                },
            ),
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("projection lane blocker should start");

    let read_daemon = daemon.clone();
    let (read_tx, read_rx) = mpsc::channel();
    let projection_read = thread::spawn(move || {
        read_tx
            .send(
                run_method(&read_daemon, "agents_list", json!({}))
                    .unwrap_or_else(|error| panic!("test command failed: {error:?}")),
            )
            .unwrap();
    });

    let projection_result = read_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("cached projection read should not wait for its refresh lane");
    assert!(projection_result.is_array());

    let foreground = run_method_ok(&daemon, "skills_backup_status", json!({}));
    assert!(foreground.is_object());

    release_tx.send(()).unwrap();
    projection_read.join().unwrap();
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn store_write_waits_for_another_sqlite_transaction() {
    let root = temp_workspace();
    let db = root.join("tendi.sqlite3");
    let store_a = tendi_core::storage::Store::open(&db).unwrap();
    let store_b = tendi_core::storage::Store::open(&db).unwrap();
    let settings = store_b.app_settings().unwrap();
    let expected_appearance = settings.appearance.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder = thread::spawn(move || {
        let conn = rusqlite::Connection::open(store_a.path()).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        started_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        conn.execute_batch("COMMIT").unwrap();
    });
    started_rx.recv().unwrap();

    let contender = thread::spawn(move || store_b.save_app_settings(settings).unwrap());
    thread::sleep(Duration::from_millis(100));
    assert!(
        !contender.is_finished(),
        "write must wait for the SQLite owner"
    );
    release_tx.send(()).unwrap();

    assert_eq!(contender.join().unwrap().appearance, expected_appearance);
    holder.join().unwrap();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn transcript_read_does_not_wait_for_database_write_lock() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let transcript = root.join("session.jsonl");
    fs::write(
            &transcript,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"hello"}]}}"#,
        )
        .unwrap();
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let (acquired_tx, acquired_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder = thread::spawn(move || {
        let conn = rusqlite::Connection::open(store.path()).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
        acquired_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        conn.execute_batch("COMMIT").unwrap();
    });
    acquired_rx.recv().unwrap();

    let request_daemon = daemon.clone();
    let path = transcript.display().to_string();
    let (response_tx, response_rx) = mpsc::channel();
    let request = thread::spawn(move || {
        let response = run_method(
            &request_daemon,
            "session_transcript",
            json!({ "path": path, "agent": "codex", "limit": 1 }),
        );
        response_tx.send(response).unwrap();
    });
    let response = response_rx.recv_timeout(Duration::from_millis(300));
    release_tx.send(()).unwrap();
    holder.join().unwrap();
    request.join().unwrap();

    let response = response
        .expect("transcript read should not wait for database write lock")
        .expect("transcript read should succeed");
    assert_eq!(response["items"].as_array().unwrap().len(), 1);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn json_rpc_boundary_uses_generated_envelope_and_numeric_errors() {
    let root = temp_workspace();
    let daemon = test_daemon(root.clone());

    let response = daemon.handle_json_rpc(json!({
        "jsonrpc": "2.0",
        "id": "test-1",
        "method": "unknown_method",
        "params": {}
    }));
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], "test-1");
    assert_eq!(response["error"]["code"], -32601);
    assert_eq!(response["error"]["data"]["kind"], "METHOD_NOT_FOUND");
    assert!(response.get("ok").is_none());

    let response = daemon.handle_json_rpc(json!({
        "jsonrpc": "2.0",
        "id": "test-2",
        "method": "sessions_snapshot",
        "params": { "unexpected": true }
    }));
    assert_eq!(response["error"]["code"], -32602);
    assert_eq!(response["error"]["data"]["kind"], "INVALID_PARAMS");

    let response = daemon.handle_json_rpc(json!({
        "jsonrpc": "2.0",
        "id": "test-3",
        "method": "sessions_snapshot"
    }));
    assert_eq!(response["error"]["code"], -32600);
    assert_eq!(response["error"]["data"]["kind"], "INVALID_REQUEST");

    let response = daemon.handle_json_rpc(json!({
        "jsonrpc": "2.0",
        "id": ["invalid"],
        "method": "sessions_snapshot",
        "params": {}
    }));
    assert!(response["id"].is_null());
    assert_eq!(response["error"]["code"], -32600);
    daemon.shutdown();
    let _ = fs::remove_dir_all(root);
}

#[test]
fn sessions_snapshot_preserves_full_session_records() {
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    let scope = daemon_scope_key(&daemon).unwrap();
    store
        .save_sessions_at_for_scope(
            &scope,
            &tendi_core::sessions::SessionScan {
                sessions: vec![tendi_core::SessionRecord {
                    id: "snapshot-session".to_string(),
                    agent: tendi_core::AgentKind::Codex,
                    title: Some("Snapshot title".to_string()),
                    project: Some(root.clone()),
                    repository: None,
                    repository_url: None,
                    logical_project_id: None,
                    logical_project_name: None,
                    path: root.join("snapshot.jsonl"),
                    started_at: Some("2026-06-23T10:00:00Z".to_string()),
                    updated_at: Some("2026-06-23T10:01:00Z".to_string()),
                    message_count: Some(2),
                    first_user_message: Some("first message".to_string()),
                    last_user_message: Some("last message".to_string()),
                    last_assistant_message: Some("answer".to_string()),
                    turn_count: Some(1),
                    model: Some("gpt-snapshot".to_string()),
                    mode: Some("default".to_string()),
                    approval_mode: None,
                    is_run_everything: None,
                    parent_session_id: None,
                    archived: None,
                    archive_supported: false,
                    resumable: true,
                    token_usage: None,
                }],
                warnings: Vec::new(),
            },
            1,
        )
        .unwrap();

    let snapshot = daemon.sessions_snapshot().unwrap();
    assert_eq!(snapshot.payload.len(), 1);
    assert_eq!(snapshot.payload[0].id, "snapshot-session");
    assert_eq!(snapshot.payload[0].model.as_deref(), Some("gpt-snapshot"));
    assert_eq!(
        snapshot.payload[0].first_user_message.as_deref(),
        Some("first message")
    );
    assert_eq!(
        snapshot.payload[0].path,
        root.join("snapshot.jsonl").display().to_string()
    );

    daemon.shutdown();
    let _ = fs::remove_file(root.with_extension("sqlite3"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn skill_update_preview_reuses_downloaded_content_after_report_ttl() {
    let _test_lock = TEST_LOCK.lock().unwrap();
    let root = temp_workspace();
    let daemon = test_daemon_without_background(root.clone());
    let (mut scan, revision) = daemon.cached_skill_projection_with_revision().unwrap();
    scan.skills.retain(|skill| skill.name == "demo");
    scan.skills[0].paths[0].source_kind = "well-known".to_string();
    scan.skills[0].paths[0].source = Some("https://example.test/skills/demo".to_string());
    let skill = &scan.skills[0];
    let id = skill.id.clone();
    let files = std::sync::Arc::new(BTreeMap::from([(
        "SKILL.md".to_string(),
        b"---\nname: demo\ndescription: Demo\n---\n\n# Cached update\n".to_vec(),
    )]));
    let report = tendi_core::skills::SkillUpdateReport {
        id: id.clone(),
        name: skill.name.clone(),
        status: "update-available".to_string(),
        current_version: Some("original".to_string()),
        latest_version: Some("checked".to_string()),
        source: Some("https://example.test/skills/demo".to_string()),
        source_kind: "well-known".to_string(),
        source_files: Some(files.clone()),
    };
    daemon
        .cache_skill_update_check(revision, &scan, &[report])
        .unwrap();
    daemon
        .state
        .skill_update_check
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .checked_at = Instant::now() - Duration::from_secs(60);
    let reports = daemon
        .cached_skill_update_reports_at_revision(
            &scan,
            &[id.clone()],
            revision,
            SkillUpdateCacheUse::Preview,
        )
        .unwrap()
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(
        reports[0].source_files.as_ref().unwrap(),
        &files
    ));
    let store = test_store(&daemon);
    let (plan, used_cached_reports) = daemon
        .plan_skill_updates_for_selection(&scan, &[id.clone()], &store)
        .unwrap();
    assert!(used_cached_reports);
    assert!(plan.can_apply());
    assert!(
        plan.directory_updates[0].files[0]
            .incoming
            .contains("# Cached update")
    );
    assert!(
        daemon
            .cached_skill_update_reports_at_revision(
                &scan,
                &[id.clone()],
                revision,
                SkillUpdateCacheUse::Check
            )
            .unwrap()
            .is_none()
    );
    let mut changed = scan.clone();
    changed.skills[0].paths[0].sha256 = "modified-local-file".to_string();
    assert!(
        daemon
            .cached_skill_update_reports_at_revision(
                &changed,
                &[id.clone()],
                revision,
                SkillUpdateCacheUse::Preview
            )
            .unwrap()
            .is_none()
    );
    daemon
        .state
        .skill_update_check
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .reports[0]
        .source_files = None;
    assert!(
        daemon
            .cached_skill_update_reports_at_revision(
                &scan,
                &[id],
                revision,
                SkillUpdateCacheUse::Preview
            )
            .unwrap()
            .is_none()
    );
    daemon.shutdown();
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn antigravity_project_config_round_trips_through_the_runtime() {
    let root = temp_workspace();
    let customizations = root.join(".agents");
    let tools_path = customizations.join("mcp_config.json");
    let hooks_path = customizations.join("hooks.json");
    let rules_path = customizations.join("rules");
    fs::create_dir(&rules_path).unwrap();
    fs::write(root.join("AGENTS.md"), "Shared instructions").unwrap();
    fs::write(
        rules_path.join("style.md"),
        "---\ntrigger: always_on\n---\nStyle rules",
    )
    .unwrap();
    fs::write(rules_path.join("ignored.md"), "No Antigravity trigger").unwrap();
    let mcp_source = json!({"mcpServers": {
        "remote": {"serverUrl": "https://example.invalid/mcp", "disabledTools": ["hidden"]},
        "local": {"command": "unused", "disabled": true}
    }});
    fs::write(&tools_path, mcp_source.to_string()).unwrap();
    let hook_source = json!({
        "check": {
            "enabled": false,
            "PreToolUse": [{"matcher": "run_command", "hooks": [{"command": "echo check"}]}],
            "Stop": [{"command": "echo done"}]
        },
        "other": {"PreToolUse": [{"matcher": "run_command", "hooks": [{"command": "echo check"}]}]}
    });
    fs::write(&hooks_path, hook_source.to_string()).unwrap();

    let external = root.join("registered");
    fs::create_dir_all(external.join(".agents")).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&external)
            .status()
            .unwrap()
            .success()
    );
    let external_hooks = external.canonicalize().unwrap().join(".agents/hooks.json");
    fs::write(
        &external_hooks,
        json!({"registered": {"Stop": [{"command": "echo registered"}]}}).to_string(),
    )
    .unwrap();

    let daemon = test_daemon_without_background(root.clone());
    let store = test_store(&daemon);
    store
        .save_project_scan_scopes(vec![root.to_string_lossy().into_owned()])
        .unwrap();
    store.scan_projects_for_workspace(&root).unwrap();
    let targets = daemon.skills_targets().unwrap();
    let antigravity = targets
        .iter()
        .find(|target| target.id == "antigravity")
        .unwrap();
    assert_eq!(antigravity.display_name, "Antigravity");
    assert!(
        Path::new(antigravity.global_path.as_deref().unwrap()).ends_with(".gemini/config/skills")
    );
    assert!(!targets.iter().any(|target| target.id == "antigravity-cli"));
    for (id, suffix) in [
        ("antigravity", ".gemini/config/skills"),
        ("antigravity-cli", ".gemini/antigravity-cli/skills"),
    ] {
        let target = id.parse::<tendi_core::SkillTarget>().unwrap();
        assert!(
            tendi_core::skill_targets::skill_target_root(
                &root,
                &target,
                tendi_core::SkillInstallScope::Global
            )
            .unwrap()
            .ends_with(suffix)
        );
        assert_eq!(
            target.agent_kind().unwrap(),
            tendi_core::AgentKind::Antigravity
        );
        assert_eq!(
            tendi_core::skill_targets::skill_target_root(
                &root,
                &target,
                tendi_core::SkillInstallScope::Project
            )
            .unwrap(),
            customizations.join("skills"),
        );
    }

    let rule_scan = daemon.rules_projection().unwrap();
    let shared = rule_scan
        .rules
        .iter()
        .filter(|rule| rule.has_source(&root.join("AGENTS.md")))
        .collect::<Vec<_>>();
    assert_eq!(shared.len(), 1);
    assert!(
        shared[0]
            .sources
            .iter()
            .any(|source| source.agent == tendi_core::AgentKind::Antigravity)
    );
    assert!(
        rule_scan
            .rules
            .iter()
            .any(|rule| rule.has_source(&rules_path.join("style.md")))
    );
    assert!(
        !rule_scan
            .rules
            .iter()
            .any(|rule| rule.has_source(&rules_path.join("ignored.md")))
    );

    daemon.mcp_projection().unwrap();
    let mcp = daemon.mcp_list().unwrap();
    let remote = mcp
        .iter()
        .find(|server| server.path == tools_path.to_string_lossy() && server.name == "remote")
        .unwrap();
    assert_eq!(remote.agent, runtime_schema::AgentKind::Antigravity);
    assert_eq!(remote.transport, "http");
    assert!(remote.enabled);
    let result = daemon
        .mcp_set_enabled(runtime_schema::McpSetEnabledRequest {
            id: remote.id.clone(),
            enabled: false,
        })
        .unwrap();
    assert!(!result.updated[0].enabled);
    let mcp_after: Value = serde_json::from_str(&fs::read_to_string(&tools_path).unwrap()).unwrap();
    assert_eq!(mcp_after["mcpServers"]["remote"]["disabled"], true);
    assert_eq!(
        mcp_after["mcpServers"]["remote"]["disabledTools"],
        json!(["hidden"])
    );
    assert_eq!(
        mcp_after["mcpServers"]["local"],
        mcp_source["mcpServers"]["local"]
    );

    daemon.hooks_projection().unwrap();
    let hooks = daemon.hooks_list().unwrap();
    assert!(hooks.iter().any(|hook| {
        hook.path == external_hooks.to_string_lossy() && hook.name.as_deref() == Some("registered")
    }));
    let check = hooks
        .iter()
        .find(|hook| {
            hook.path == hooks_path.to_string_lossy() && hook.name.as_deref() == Some("check")
        })
        .unwrap();
    assert_eq!(check.agent, runtime_schema::AgentKind::Antigravity);
    assert_eq!(check.event, "PreToolUse, Stop");
    assert!(!check.enabled);
    let preview = daemon
        .hook_source_read(
            serde_json::from_value(json!({
                "agent": "antigravity", "path": hooks_path, "expectedTrustHash": check.trust_hash,
                "event": check.event, "name": check.name,
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(preview.preview_scope, "hook");
    assert_eq!(
        serde_json::from_str::<Value>(&preview.content).unwrap(),
        json!({"check": hook_source["check"]})
    );
    let result = daemon
        .hook_set_enabled(runtime_schema::HookSetEnabledRequest {
            id: check.id.clone(),
            enabled: true,
        })
        .unwrap();
    let updated = result
        .updated
        .iter()
        .find(|hook| hook.id == check.id)
        .unwrap();
    assert!(updated.enabled);
    let hooks_after: Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(hooks_after["check"]["enabled"], true);
    assert_eq!(
        hooks_after["check"]["PreToolUse"],
        hook_source["check"]["PreToolUse"]
    );
    assert_eq!(hooks_after["other"], hook_source["other"]);
    daemon
        .hook_delete(runtime_schema::HookDeleteRequest {
            id: check.id.clone(),
        })
        .unwrap();
    let hooks_after: Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(hooks_after, json!({"other": hook_source["other"]}));

    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn antigravity_session_watch_publishes_metadata_transcript_and_search() {
    const ID: &str = "ec33ebf9-0cba-4100-8142-c61503f6c587";
    let root = temp_workspace();
    let app_data = root.join("antigravity");
    let path = app_data
        .join("brain")
        .join(ID)
        .join(".system_generated/logs/transcript.jsonl");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        &path,
        include_str!("../../tendi-core/testdata/transcripts/antigravity.jsonl"),
    )
    .unwrap();
    let db_path = app_data.join("conversation_summaries.db");
    let native = rusqlite::Connection::open(&db_path).unwrap();
    native.execute_batch(
        "CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY, title TEXT, workspace_uris TEXT, parent_conversation_id TEXT
        )",
    ).unwrap();
    let workspace_uri = format!("file://{}", root.display());
    native
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, NULL)",
            [ID, "Demo release", &json!([workspace_uri]).to_string()],
        )
        .unwrap();

    let daemon = test_daemon_without_background(root.clone());
    let scope = daemon_scope_key(&daemon).unwrap();
    let (upserts, _, _, _, _, _) =
        process_session_watch_paths_once(&daemon, std::slice::from_ref(&path), &scope).unwrap();
    assert_eq!(upserts.len(), 1);
    let session = &upserts[0];
    assert_eq!(session.id, ID);
    assert_eq!(session.agent, tendi_core::AgentKind::Antigravity);
    assert_eq!(session.title.as_deref(), Some("Demo release"));
    assert_eq!(
        session.first_user_message.as_deref(),
        Some("Look up the demo release.")
    );
    assert_eq!(
        session.last_assistant_message.as_deref(),
        Some("The demo release is ready.")
    );
    assert_eq!(session.project.as_deref(), Some(root.as_path()));
    assert!(!session.resumable);

    let snapshot = daemon.sessions_snapshot().unwrap();
    assert_eq!(
        snapshot.payload[0].agent,
        runtime_schema::AgentKind::Antigravity
    );
    let page = daemon
        .session_transcript(
            serde_json::from_value(json!({
                "path": path, "agent": "antigravity", "sessionId": ID,
            }))
            .unwrap(),
        )
        .unwrap();
    let kinds = page
        .items
        .iter()
        .map(|item| item.kind.as_str())
        .collect::<Vec<_>>();
    assert_eq!(kinds, ["user", "thinking", "tool", "tool", "assistant"]);
    assert_eq!(page.items[3].result.as_deref(), Some("Demo release result"));
    let search = daemon
        .session_transcript_search(
            serde_json::from_value(json!({
                "path": path, "agent": "antigravity", "sessionId": ID, "query": "release is ready",
                "scopes": {"user": true, "assistant": true, "system": false, "tool": false}
            }))
            .unwrap(),
        )
        .unwrap();
    assert_eq!(search.hits.len(), 1);
    test_store(&daemon)
        .rebuild_scoped_session_search_for_scope(&scope)
        .unwrap();
    let hits = daemon
        .sessions_search(serde_json::from_value(json!({"query": "release is ready"})).unwrap())
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, ID);

    native
        .execute(
            "UPDATE conversation_summaries SET title = ?1",
            ["Renamed release"],
        )
        .unwrap();
    let (upserts, _, _, _, _, _) =
        process_session_watch_paths_once(&daemon, std::slice::from_ref(&db_path), &scope).unwrap();
    assert_eq!(upserts[0].title.as_deref(), Some("Renamed release"));

    daemon.shutdown();
    fs::remove_dir_all(root).unwrap();
}
