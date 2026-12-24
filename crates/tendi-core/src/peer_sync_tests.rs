use super::*;

#[test]
fn three_way_merge_covers_all_bidirectional_and_main_wins_cases() {
    let absent = ItemState::absent();
    let v1 = ItemState {
        deleted: false,
        content_sha256: "aaa",
    };
    let v2 = ItemState {
        deleted: false,
        content_sha256: "bbb",
    };

    // Unchanged on both sides
    assert_eq!(decide_three_way(&v1, &v1, &v1), MergeDecision::Ack);

    // Main created, peer never had it
    assert_eq!(decide_three_way(&v1, &absent, &absent), MergeDecision::PullFromMain);

    // Peer created, main never had it
    assert_eq!(decide_three_way(&absent, &v1, &absent), MergeDecision::PushToMain);

    // Main updated, peer unchanged
    assert_eq!(decide_three_way(&v2, &v1, &v1), MergeDecision::PullFromMain);

    // Peer updated, main unchanged
    assert_eq!(decide_three_way(&v1, &v2, &v1), MergeDecision::PushToMain);

    // Main deleted, peer unchanged
    assert_eq!(decide_three_way(&absent, &v1, &v1), MergeDecision::PullFromMain);

    // Peer deleted, main unchanged
    assert_eq!(decide_three_way(&v1, &absent, &v1), MergeDecision::PushToMain);

    // Concurrent edits to different values -> main wins
    assert_eq!(decide_three_way(&v2, &ItemState { deleted: false, content_sha256: "ccc" }, &v1), MergeDecision::MainWins);

    // Main updated while peer deleted -> main wins
    assert_eq!(decide_three_way(&v2, &absent, &v1), MergeDecision::MainWins);

    // Main deleted while peer updated -> main wins
    assert_eq!(decide_three_way(&absent, &v2, &v1), MergeDecision::MainWins);

    // Initial pairing where both have different content -> main wins
    assert_eq!(decide_three_way(&v1, &v2, &absent), MergeDecision::MainWins);

    // Initial pairing where both already have identical content -> ack
    assert_eq!(decide_three_way(&v1, &v1, &absent), MergeDecision::Ack);
}

#[test]
fn normalizes_remote_urls_and_validates_listen_addrs() {
    assert_eq!(
        normalize_remote_url("100.64.0.1:17890").unwrap(),
        "http://100.64.0.1:17890"
    );
    assert_eq!(
        normalize_remote_url("https://mac-mini.tailnet.ts.net/").unwrap(),
        "https://mac-mini.tailnet.ts.net"
    );
    assert!(normalize_remote_url("http://user:pass@100.64.0.1:17890").is_err());
    assert!(normalize_remote_url("").is_err());
    assert!(validate_listen_addr("0.0.0.0:17890").is_ok());
    assert!(validate_listen_addr("100.64.0.1:17890").is_ok());
    assert!(validate_listen_addr("not-an-addr").is_err());

    let (url, token) = parse_pair_uri("tendi-sync://100.64.0.1:17890#abc123").unwrap();
    assert_eq!(url, "http://100.64.0.1:17890");
    assert_eq!(token, "abc123");
    assert!(parse_pair_uri("http://100.64.0.1:17890").is_none());
    assert!(parse_pair_uri("tendi-sync://100.64.0.1:17890#").is_none());
}

#[test]
fn blob_roundtrip_verifies_sha256_integrity() {
    let raw = b"hello sync world".repeat(128);
    let sha = sha256_hex(&raw);
    let compressed = compress_blob(&raw).unwrap();
    let decoded = decompress_and_verify_blob(&compressed, &sha).unwrap();
    assert_eq!(decoded, raw);

    let wrong = sha256_hex(b"other");
    assert!(decompress_and_verify_blob(&compressed, &wrong).is_err());
}

#[test]
fn constant_time_token_comparison_and_generation() {
    let token = generate_sync_token();
    assert_eq!(token.len(), 64);
    assert!(constant_time_eq(token.as_bytes(), token.as_bytes()));
    assert!(!constant_time_eq(token.as_bytes(), b"wrong"));
}

#[test]
fn prompts_reconcile_and_commit_bidirectionally_with_main_wins_conflict() {
    let suffix = unix_now();
    let root = std::env::temp_dir().join(format!("tendi-peer-sync-test-{}-{suffix}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let main_db = root.join("main.sqlite3");
    let peer_db = root.join("peer.sqlite3");
    let cwd = root.join("workspace");
    fs::create_dir_all(&cwd).unwrap();

    let main_store = Store::open(&main_db).unwrap();
    let peer_store = Store::open(&peer_db).unwrap();

    let only_prompts = PeerSyncCategories {
        skills: false,
        mcp: false,
        rules: false,
        hooks: false,
        prompts: true,
    };

    let mut main_cfg = PeerSyncConfig::default_for_new_device();
    main_cfg.role = PeerSyncRole::Main;
    main_cfg.sync_token = generate_sync_token();
    main_cfg.categories = only_prompts.clone();
    main_store.save_peer_sync_config(&main_cfg).unwrap();

    let mut peer_cfg = PeerSyncConfig::default_for_new_device();
    peer_cfg.role = PeerSyncRole::Peer;
    peer_cfg.remote_url = "http://127.0.0.1:17890".to_string();
    peer_cfg.sync_token = main_cfg.sync_token.clone();
    peer_cfg.categories = only_prompts.clone();
    peer_store.save_peer_sync_config(&peer_cfg).unwrap();

    // Main creates prompt A, Peer creates prompt B, both create prompt C with different bodies.
    main_store
        .save_prompt(PromptWrite {
            id: Some("p-main".into()),
            title: "Main Prompt".into(),
            tags: vec!["ops".into()],
            body: "from main".into(),
        })
        .unwrap();
    main_store
        .save_prompt(PromptWrite {
            id: Some("p-conflict".into()),
            title: "Conflict".into(),
            tags: vec![],
            body: "main version".into(),
        })
        .unwrap();

    peer_store
        .save_prompt(PromptWrite {
            id: Some("p-peer".into()),
            title: "Peer Prompt".into(),
            tags: vec!["dev".into()],
            body: "from peer".into(),
        })
        .unwrap();
    peer_store
        .save_prompt(PromptWrite {
            id: Some("p-conflict".into()),
            title: "Conflict".into(),
            tags: vec![],
            body: "peer version".into(),
        })
        .unwrap();

    let (peer_snapshot, _, _) =
        refresh_local_sync_items(&peer_store, &cwd, &peer_cfg).unwrap();
    let peer_items = peer_store.list_sync_items().unwrap();

    let reconcile = handle_main_reconcile(
        &main_store,
        &cwd,
        &main_db,
        &WireReconcileRequest {
            peer_device_id: peer_cfg.device_id.clone(),
            peer_last_rev: 0,
            categories: only_prompts.clone(),
            excluded_ids: Vec::new(),
            items: peer_items.iter().map(WirePeerItem::from).collect(),
        },
    )
    .unwrap();

    let mut saw_pull_main = false;
    let mut saw_push_peer = false;
    let mut saw_main_wins = false;
    let main_cache = blob_cache_dir_for_db(&main_db);

    for action in &reconcile.actions {
        match action {
            WireReconcileAction::PullFromMain { item } if item.entity_id == "prompt:p-main" => {
                saw_pull_main = true;
            }
            WireReconcileAction::PushToMain {
                entity_id,
                missing_blobs,
            } if entity_id == "prompt:p-peer" => {
                saw_push_peer = true;
                for sha in missing_blobs {
                    let raw = read_blob_from_snapshot_or_cache(
                        &peer_snapshot,
                        &blob_cache_dir_for_db(&peer_db),
                        sha,
                    )
                    .unwrap()
                    .unwrap();
                    write_cached_blob(&main_cache, sha, &raw).unwrap();
                }
            }
            WireReconcileAction::MainWins { item } if item.entity_id == "prompt:p-conflict" => {
                saw_main_wins = true;
            }
            _ => {}
        }
    }
    assert!(saw_pull_main, "expected PullFromMain for prompt:p-main");
    assert!(saw_push_peer, "expected PushToMain for prompt:p-peer");
    assert!(saw_main_wins, "expected MainWins for prompt:p-conflict");

    // Commit peer's new prompt to main.
    let push_item = peer_items
        .iter()
        .find(|item| item.entity_id == "prompt:p-peer")
        .unwrap();
    let (commit, _) = handle_main_commit(
        &main_store,
        &cwd,
        &main_db,
        &WireCommitRequest {
            peer_device_id: peer_cfg.device_id.clone(),
            items: vec![WirePeerItem::from(push_item)],
        },
    )
    .unwrap();
    assert_eq!(commit.results.len(), 1);
    assert_eq!(commit.results[0].status, "applied");
    assert!(
        main_store
            .list_prompts()
            .unwrap()
            .iter()
            .any(|p| p.id == "p-peer" && p.body == "from peer")
    );

    // Excluding an item on peer must never emit a delete tombstone to main.
    peer_store
        .replace_sync_exclusions(&["prompt:p-main".to_string()])
        .unwrap();
    let (_, _, _) = refresh_local_sync_items(&peer_store, &cwd, &peer_cfg).unwrap();
    let after_exclude = handle_main_reconcile(
        &main_store,
        &cwd,
        &main_db,
        &WireReconcileRequest {
            peer_device_id: peer_cfg.device_id.clone(),
            peer_last_rev: commit.main_rev,
            categories: only_prompts.clone(),
            excluded_ids: vec!["prompt:p-main".to_string()],
            items: peer_store
                .list_sync_items()
                .unwrap()
                .iter()
                .map(WirePeerItem::from)
                .collect(),
        },
    )
    .unwrap();
    assert!(
        !after_exclude.actions.iter().any(|action| match action {
            WireReconcileAction::Ack { entity_id, .. }
            | WireReconcileAction::PushToMain { entity_id, .. } => entity_id == "prompt:p-main",
            WireReconcileAction::PullFromMain { item }
            | WireReconcileAction::MainWins { item } => item.entity_id == "prompt:p-main",
        }),
        "excluded item must be completely skipped during reconcile"
    );
    assert!(
        main_store
            .list_prompts()
            .unwrap()
            .iter()
            .any(|p| p.id == "p-main"),
        "excluding on peer must never delete the item on main"
    );

    let _ = fs::remove_dir_all(&root);
}
