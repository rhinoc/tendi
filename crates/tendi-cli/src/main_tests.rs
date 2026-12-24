use super::*;
use tendi_core::generated::runtime_contract::CommandName;

#[test]
fn sessions_current_accepts_provider_selection() {
    let cli = Cli::try_parse_from([
        "tendi", "sessions", "current", "--agent", "claude", "--json",
    ])
    .unwrap();
    let Command::Sessions {
        command:
            SessionCommand::Current {
                agent: Some(AgentArg::Claude),
                json: true,
                ..
            },
    } = cli.command
    else {
        panic!("unexpected command");
    };
}

#[test]
fn current_transcript_infers_provider_without_a_path() {
    let cli =
        Cli::try_parse_from(["tendi", "sessions", "transcript", "--current", "--json"]).unwrap();
    let Command::Sessions {
        command:
            SessionCommand::Transcript {
                path: None,
                current: true,
                agent: None,
                json: true,
                ..
            },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert!(
        Cli::try_parse_from([
            "tendi",
            "sessions",
            "transcript",
            "--current",
            "--agent",
            "cursor"
        ])
        .is_ok()
    );
}

#[test]
fn transcript_requires_either_current_or_path_with_provider() {
    for args in [
        vec!["tendi", "sessions", "transcript"],
        vec!["tendi", "sessions", "transcript", "/session.jsonl"],
        vec!["tendi", "sessions", "transcript", "--agent", "codex"],
        vec![
            "tendi",
            "sessions",
            "transcript",
            "/session.jsonl",
            "--current",
        ],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
    let cli = Cli::try_parse_from([
        "tendi",
        "sessions",
        "transcript",
        "/session.jsonl",
        "--agent",
        "codex",
        "--json",
    ])
    .unwrap();
    let Command::Sessions {
        command:
            SessionCommand::Transcript {
                path: Some(path),
                current: false,
                agent: Some(AgentArg::Codex),
                json: true,
                ..
            },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(path, "/session.jsonl");
}

#[test]
fn recall_filters_and_excerpt_source_constraints_are_exposed_by_cli() {
    assert!(
        Cli::try_parse_from([
            "tendi",
            "sessions",
            "search",
            "叭哥说",
            "--cwd",
            "/douvo",
            "--cwd",
            "/old-douvo",
            "--cwd-exact",
            "--since",
            "2026-06-01",
            "--until",
            "2026-07-01",
            "--agent",
            "codex",
            "--role",
            "user",
            "--sort",
            "time-asc",
            "--limit",
            "5",
            "--fields",
            "id,path,snippet",
            "--json"
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "tendi",
            "sessions",
            "transcript",
            "--session",
            "session-id",
            "--match",
            "叭哥说",
            "--role",
            "user",
            "--around",
            "2",
            "--json"
        ])
        .is_ok()
    );
    for args in [
        vec![
            "tendi",
            "sessions",
            "transcript",
            "--session",
            "id",
            "--current",
        ],
        vec![
            "tendi",
            "sessions",
            "transcript",
            "/source",
            "--session",
            "id",
            "--agent",
            "codex",
        ],
        vec![
            "tendi",
            "sessions",
            "transcript",
            "--session",
            "id",
            "--all",
            "--match",
            "word",
        ],
        vec![
            "tendi",
            "sessions",
            "search",
            "word",
            "--fields",
            "token_usage",
            "--json",
        ],
    ] {
        assert!(Cli::try_parse_from(args).is_err());
    }
}

#[test]
fn projection_refresh_retries_only_the_pure_scan_after_concurrent_invalidation() {
    let Some(root) = isolated_database_test_root(
        "projection_refresh_retries_only_the_pure_scan_after_concurrent_invalidation",
    ) else {
        return;
    };
    let store = tendi_core::storage::Store::open(root.join("test.sqlite3")).unwrap();
    let scans = std::cell::Cell::new(0);
    let publications = std::cell::Cell::new(0);
    let result = refresh_projection(
        &store,
        &root,
        "rules",
        || {
            scans.set(scans.get() + 1);
            if scans.get() == 1 {
                store.invalidate_projection("rules", &root)?;
            }
            Ok(tendi_core::RuleScan {
                rules: vec![],
                warnings: vec![],
            })
        },
        |scan, captured| {
            let applied = store.save_rules_for_workspace_if_revision(&root, scan, captured)?;
            if applied {
                publications.set(publications.get() + 1);
            }
            Ok(applied)
        },
    )
    .unwrap();
    assert!(result.rules.is_empty());
    assert_eq!(scans.get(), 2);
    assert_eq!(publications.get(), 1);
    let state = store
        .read_projection_refresh_state::<tendi_core::RuleScan>("rules", &root)
        .unwrap();
    assert!(!state.full_refresh);
    assert!(state.resources.is_empty());
    drop(store);
}

#[test]
fn projection_refresh_contention_leaves_durable_work_pending() {
    let Some(root) =
        isolated_database_test_root("projection_refresh_contention_leaves_durable_work_pending")
    else {
        return;
    };
    let store = tendi_core::storage::Store::open(root.join("test.sqlite3")).unwrap();
    let result = refresh_projection(
        &store,
        &root,
        "rules",
        || {
            store.invalidate_projection("rules", &root)?;
            Ok(tendi_core::RuleScan {
                rules: vec![],
                warnings: vec![],
            })
        },
        |scan, captured| store.save_rules_for_workspace_if_revision(&root, scan, captured),
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("refresh remains pending")
    );
    let state = store
        .read_projection_refresh_state::<tendi_core::RuleScan>("rules", &root)
        .unwrap();
    assert!(state.full_refresh);
    assert!(state.snapshot.is_none());
    drop(store);
}

#[test]
fn sync_cli_parses_main_peer_and_test_subcommands() {
    let cli = Cli::try_parse_from(["tendi", "sync", "main", "--listen", "100.64.0.1:17890"]).unwrap();
    let Command::Sync {
        command: SyncCommand::Main { listen, .. },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(listen, "100.64.0.1:17890");

    let cli = Cli::try_parse_from([
        "tendi",
        "sync",
        "peer",
        "100.64.0.1:17890",
        "--token",
        "secret-token",
    ])
    .unwrap();
    let Command::Sync {
        command: SyncCommand::Peer { remote_url, token, .. },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(remote_url, "100.64.0.1:17890");
    assert_eq!(token.as_deref(), Some("secret-token"));

    let cli = Cli::try_parse_from([
        "tendi",
        "sync",
        "peer",
        "tendi-sync://100.64.0.1:17890#secret-token",
    ])
    .unwrap();
    let Command::Sync {
        command: SyncCommand::Peer { remote_url, token, .. },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(remote_url, "tendi-sync://100.64.0.1:17890#secret-token");
    assert!(token.is_none());

    let cli = Cli::try_parse_from(["tendi", "sync", "discover", "--json"]).unwrap();
    assert!(matches!(
        cli.command,
        Command::Sync {
            command: SyncCommand::Discover { json: true }
        }
    ));
}

#[test]
fn standalone_search_drains_committed_dirty_sessions_without_a_daemon() {
    let Some(root) = isolated_database_test_root(
        "standalone_search_drains_committed_dirty_sessions_without_a_daemon",
    ) else {
        return;
    };
    let store = tendi_core::storage::Store::open(root.join("test.sqlite3")).unwrap();
    let scope = workspace_scope_key(&root).unwrap();
    let path = root.join("session.jsonl");
    std::fs::write(&path, "{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"standaloneneedle\"}]}}\n").unwrap();
    let session: tendi_core::SessionRecord = serde_json::from_value(serde_json::json!({
        "id":"cli-search", "agent":"codex", "path":path,
    }))
    .unwrap();
    store
        .apply_session_changes_for_scope(&scope, &[session], &[])
        .unwrap();
    assert_eq!(
        store.pending_session_search_scopes().unwrap(),
        [scope.clone()]
    );
    refresh_session_search(&store, &scope).unwrap();
    assert!(store.pending_session_search_scopes().unwrap().is_empty());
    assert_eq!(
        store
            .search_sessions_for_scope(&scope, "standaloneneedle", None)
            .unwrap()
            .len(),
        1
    );
    drop(store);
}

#[test]
fn skill_add_accepts_extended_target_and_project_scope() {
    let cli = Cli::try_parse_from([
        "tendi", "skills", "add", "./repo", "--to", "opencode", "--scope", "project",
    ])
    .unwrap();
    let Command::Skills {
        command: SkillCommand::Add { to, scope, .. },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(to.id(), "opencode");
    assert_eq!(scope, tendi_core::SkillInstallScope::Project);
}

#[test]
fn skill_link_keeps_legacy_shared_target() {
    let cli =
        Cli::try_parse_from(["tendi", "skills", "link", "./skill", "--to", "shared"]).unwrap();
    let Command::Skills {
        command: SkillCommand::Link { to, scope, .. },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert_eq!(to.id(), "shared");
    assert_eq!(scope, tendi_core::SkillInstallScope::Global);
}

#[test]
fn skill_restore_accepts_dry_run_and_yes() {
    let cli = Cli::try_parse_from(["tendi", "skills", "restore", "--dry-run", "--yes"]).unwrap();
    let Command::Skills {
        command: SkillCommand::Restore { dry_run, yes },
    } = cli.command
    else {
        panic!("unexpected command");
    };
    assert!(dry_run);
    assert!(yes);
}

#[test]
fn generated_runtime_client_emits_json_rpc_method_and_params() {
    let mut client = RuntimeClient::new();
    let request =
        client.sessions_snapshot(tendi_core::generated::runtime_contract::EmptyRequest::default());
    assert_eq!(request.jsonrpc, "2.0");
    assert_eq!(request.method, "sessions_snapshot");
    assert_eq!(request.params, serde_json::json!({}));
}

#[test]
fn generated_runtime_client_decodes_json_rpc_success_and_error() {
    let result = RuntimeClient::decode_response(
        CommandName::SessionsSnapshot,
        &serde_json::json!("cli-1"),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": "cli-1",
            "result": {
                "scopeKey": "workspace:/repo",
                "domain": "sessions",
                "revision": 0,
                "schemaVersion": 1,
                "snapshotId": "snapshot-1",
                "payload": []
            }
        }),
    )
    .unwrap();
    assert_eq!(result["domain"], "sessions");

    let error = RuntimeClient::decode_response(
        CommandName::SessionsSnapshot,
        &serde_json::json!("cli-1"),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": "cli-1",
            "error": { "code": -32002, "message": "conflict", "data": { "kind": "CONFLICT" } }
        }),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "CONFLICT: conflict");
}

// Store maintenance owns background connections until process exit. Remove the
// database only after that lifetime ends, as the other isolated CLI tests do.
fn isolated_database_test_root(test_name: &str) -> Option<std::path::PathBuf> {
    const CHILD_ROOT: &str = "TENDI_CLI_DATABASE_TEST_ROOT";
    if let Some(root) = env::var_os(CHILD_ROOT) {
        return Some(root.into());
    }
    let root = env::temp_dir().join(format!(
        "tendi-cli-{test_name}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let output = std::process::Command::new(env::current_exe().unwrap())
        .args(["--exact", &format!("tests::{test_name}"), "--nocapture"])
        .env(CHILD_ROOT, &root)
        .output()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
    assert!(
        output.status.success(),
        "isolated database test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    None
}

#[test]
fn sessions_stats_cli_flags_and_conflicts_parse_as_expected() {
    assert!(
        Cli::try_parse_from([
            "tendi",
            "sessions",
            "stats",
            "--all",
            "--by",
            "month",
            "--rank-sessions",
            "aborts",
            "--top",
            "15",
            "--cwd",
            "/repo/a",
            "--cwd",
            "/repo/b",
            "--cwd-exact",
            "--agent",
            "codex",
            "--refresh",
            "--json",
        ])
        .is_ok()
    );
    assert!(
        Cli::try_parse_from([
            "tendi",
            "sessions",
            "stats",
            "--since",
            "2026-01-01",
            "--until",
            "2026-12-31",
            "--by",
            "week",
            "--json",
        ])
        .is_ok()
    );
    for invalid in [
        vec!["tendi", "sessions", "stats", "--all", "--days", "30"],
        vec![
            "tendi",
            "sessions",
            "stats",
            "--all",
            "--since",
            "2026-01-01",
        ],
        vec![
            "tendi",
            "sessions",
            "stats",
            "--days",
            "30",
            "--since",
            "2026-01-01",
        ],
        vec!["tendi", "sessions", "stats", "--cwd-exact"],
    ] {
        assert!(
            Cli::try_parse_from(invalid.clone()).is_err(),
            "expected error for {invalid:?}"
        );
    }
}

#[test]
fn run_changeset_reserves_skill_directories_before_preparing_write_transaction() {
    let Some(root) = isolated_database_test_root(
        "run_changeset_reserves_skill_directories_before_preparing_write_transaction",
    ) else {
        return;
    };
    let skill_dir = root.join("skills/demo");
    let skill_file = skill_dir.join("SKILL.md");
    let policy_file = skill_dir.join("agents/openai.yaml");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(&skill_file, "---\nname: demo\n---\n").unwrap();

    let changeset = tendi_core::skills::ChangeSet {
        changes: vec![tendi_core::skills::FileChange {
            path: policy_file.clone(),
            before_sha256: None,
            before: None,
            after: "policy:\n  allow_implicit_invocation: false\n".to_string(),
        }],
    };
    unsafe {
        env::set_var("TENDI_DB_PATH", root.join("tendi.sqlite3"));
    }
    let applied = run_changeset(changeset, false, true, &root, &[skill_dir]).unwrap();
    assert!(applied);
    assert!(
        std::fs::read_to_string(&policy_file)
            .unwrap()
            .contains("allow_implicit_invocation: false")
    );
}
