use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use toml::Value as TomlValue;

use crate::{
    mcp::{McpProbeState, McpServerRecord},
    providers::SessionMessageKind,
    skills::AgentKind,
};

use super::{
    AgentProvider, CODEX_MCP_ACCESS_TOKEN_CACHE, CODEX_PLUGIN_READ_ONLY_REASON,
    CodexMcpAccessTokenCacheKey, CodexMcpOAuthStore, CodexProvider, ProviderContext,
    SkillVisibility, codex_mcp_probe_env, codex_mcp_probe_timeout, codex_plugin_probe_spec,
    filter_codex_config_servers_shadowed_by_plugins, hook_current_hash,
    load_codex_mcp_access_token_cached, parse_codex_hook_file, preserve_codex_plugin_identity,
    render_codex_policy,
};

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "tendi-codex-rules-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time before epoch")
            .as_nanos()
    ))
}

#[test]
fn identifies_codex_desktop_app_server_executables() {
    for path in [
        "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
        "/Applications/Codex.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
    ] {
        assert!(super::is_codex_app_server(std::path::Path::new(path)));
    }
    for path in [
        "/Users/ryan/.codex/packages/app-server-daemon/current/bin/codex",
        "/usr/local/bin/codex",
        "/Applications/Other.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex",
    ] {
        assert!(!super::is_codex_app_server(std::path::Path::new(path)));
    }
}

#[test]
fn selected_skill_message_is_context_and_emits_skill_evidence() {
    let value = json!({
        "type": "response_item",
        "timestamp": "2026-06-24T10:00:00Z",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": "<skill>\n<name>foo</name>\n<path>/tmp/foo/SKILL.md</path>\n</skill>"
            }],
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": ["skills.selected_skill_instructions"]
            }
        }
    });

    assert_eq!(
        CodexProvider.session_message_kind(&value),
        Some(SessionMessageKind::Context)
    );
    let evidence = super::codex_selected_skill_candidate(&value).expect("skill evidence");
    assert_eq!(evidence.name.as_deref(), Some("foo"));
    assert_eq!(evidence.path.as_deref(), Some("/tmp/foo/SKILL.md"));

    let mut items = Vec::new();
    super::parse_transcript(&value, &mut items);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, "context");
    assert_eq!(items[0].tag.as_deref(), Some("Skill"));
}

#[test]
fn scans_paginated_zstd_rollouts_as_archived_sessions() {
    let root = temp_dir();
    let archived = root.join("archived_sessions");
    fs::create_dir_all(&archived).unwrap();
    let id = "019e5ee9-9b6f-7ab0-a87f-5422b22b06ed";
    let path = archived.join(format!("rollout-2026-05-25T19-33-48-{id}.jsonl.zst"));
    let contents = concat!(
        "{\"timestamp\":\"2026-05-25T19:33:49Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"hello\"}]}}\n",
        "{\"timestamp\":\"2026-05-25T19:33:50Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":100,\"output_tokens\":20,\"total_tokens\":120}}}}\n"
    );
    let mut encoder = zstd::Encoder::new(fs::File::create(&path).unwrap(), 0).unwrap();
    std::io::Write::write_all(&mut encoder, contents.as_bytes()).unwrap();
    encoder.finish().unwrap();

    let mut sessions = Vec::new();
    super::scan_jsonl_sessions_for_test(&archived, &mut sessions, None);

    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, id);
    assert_eq!(sessions[0].path, path);
    assert_eq!(sessions[0].archived, Some(true));
    assert_eq!(sessions[0].first_user_message.as_deref(), Some("hello"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn open_page_additional_content_is_not_a_user_message_or_transcript_item() {
    let value = json!({
        "type": "response_item",
        "timestamp": "2026-10-13T09:29:50.519Z",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>"
            }],
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": ["additional_content.codex_apps_open_page"]
            }
        }
    });

    assert_eq!(CodexProvider.session_message_kind(&value), None);
    assert_eq!(
        crate::sessions::extract_session_message_for_agent(AgentKind::Codex, &value),
        None
    );
    assert_eq!(
        crate::sessions::extract_session_title_for_agent(AgentKind::Codex, &value),
        None
    );
    let mut items = Vec::new();
    super::parse_transcript(&value, &mut items);
    assert!(items.is_empty());
}

#[test]
fn ordinary_user_text_with_content_kind_remains_a_user_message() {
    let value = json!({
        "type": "response_item",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{ "type": "input_text", "text": "whats next" }],
            "internal_chat_message_metadata_passthrough": {
                "content_item_kinds": ["user.text"]
            }
        }
    });

    assert_eq!(
        CodexProvider.session_message_kind(&value),
        Some(SessionMessageKind::User)
    );
    assert_eq!(
        crate::sessions::extract_session_message_for_agent(AgentKind::Codex, &value),
        Some(("user", "whats next".to_string()))
    );
    let mut items = Vec::new();
    super::parse_transcript(&value, &mut items);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, "user");
    assert_eq!(items[0].body, "whats next");
}

#[test]
fn skill_wrapper_without_metadata_is_context_and_emits_skill_evidence() {
    let value = json!({
        "type": "response_item",
        "timestamp": "2026-08-31T06:32:20.291Z",
        "payload": {
            "type": "message",
            "role": "user",
            "content": [{
                "type": "input_text",
                "text": "<skill>\n<name>datafinder</name>\n<path>/tmp/datafinder/SKILL.md</path>\n---\nname: datafinder\n---</skill>"
            }]
        }
    });

    assert_eq!(
        CodexProvider.session_message_kind(&value),
        Some(SessionMessageKind::Context)
    );
    let evidence = super::codex_selected_skill_candidate(&value).expect("skill evidence");
    assert_eq!(evidence.name.as_deref(), Some("datafinder"));
    assert_eq!(evidence.path.as_deref(), Some("/tmp/datafinder/SKILL.md"));

    let mut items = Vec::new();
    super::parse_transcript(&value, &mut items);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, "context");
    assert_eq!(items[0].tag.as_deref(), Some("Skill"));
}

#[test]
fn scans_model_instructions_file_declared_by_codex_config() {
    let root = temp_dir();
    let home = root.join("home");
    let codex_home = home.join(".codex");
    let instructions = codex_home.join("instructions.md");
    fs::create_dir_all(&codex_home).expect("create Codex home");
    fs::write(
        codex_home.join("config.toml"),
        "model_instructions_file = \"instructions.md\"\n",
    )
    .expect("write Codex config");
    fs::write(&instructions, "custom Codex instructions").expect("write instructions");

    let context = ProviderContext {
        home: Some(home),
        project_dirs: Vec::new(),
    };
    let mut rules = Vec::new();
    let mut warnings = Vec::new();
    CodexProvider.scan_rules(&context, &mut rules, &mut warnings);

    assert!(warnings.is_empty(), "warnings: {warnings:#?}");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].sources[0].kind, "model-instructions-file");
    assert_eq!(rules[0].sources[0].scope, "global");
    assert_eq!(rules[0].sources[0].path, instructions);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn codex_plugin_probe_inherits_runtime_environment_and_timeout() {
    let root = temp_dir();
    let codex_home = root.join(".codex");
    let plugin_root = codex_home.join("plugins/cache/openai-bundled/demo/1.0");
    fs::create_dir_all(&plugin_root).expect("create plugin root");
    fs::write(
            codex_home.join("config.toml"),
            "[mcp_servers.runtime]\ncommand = \"/tmp/node-repl\"\n\n[mcp_servers.runtime.env]\nNODE_REPL_NODE_PATH = \"/tmp/node\"\nNODE_REPL_NODE_MODULE_DIRS = \"/tmp/node-modules\"\n",
        )
        .expect("write Codex config");
    let spec = serde_json::json!({
        "command": "node",
        "args": ["scripts/launch.mjs"],
        "env_vars": ["PATH"],
        "startup_timeout_sec": 120
    });

    let env = codex_mcp_probe_env(&spec, Some(&plugin_root));
    assert_eq!(
        env.get("CODEX_HOME"),
        Some(&codex_home.display().to_string())
    );
    assert_eq!(
        env.get("CUA_REPL_NODE_REPL_PATH"),
        Some(&"/tmp/node-repl".to_string())
    );
    assert_eq!(
        env.get("NODE_REPL_NODE_MODULE_DIRS"),
        Some(&"/tmp/node-modules".to_string())
    );
    let path = std::env::var("PATH").expect("PATH is available in the test process");
    assert_eq!(env.get("PATH"), Some(&path));
    assert_eq!(
        codex_mcp_probe_timeout(&spec),
        Some(Duration::from_secs(120))
    );
    let normalized = codex_plugin_probe_spec(&spec, Some(&plugin_root));
    assert_eq!(normalized["command"], "/tmp/node");
    assert_eq!(normalized["cwd"], plugin_root.display().to_string());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn codex_config_entry_is_shadowed_by_matching_plugin_server() {
    let server = |name: &str| McpServerRecord {
        agent: AgentKind::Codex,
        name: name.to_string(),
        scope: "global".to_string(),
        transport: "stdio".to_string(),
        enabled: false,
        status: "disabled".to_string(),
        path: PathBuf::new(),
        trust_hash: "hash".to_string(),
        probe_cache_version: 0,
        probe_state: McpProbeState::Unknown,
        server_path: vec!["mcp_servers".to_string()],
        read_only_reason: None,
        server_name: None,
        server_title: None,
        server_version: None,
        server_description: None,
        server_website_url: None,
        probe_error: None,
        icons: Vec::new(),
        tools: Vec::new(),
    };
    let mut config_servers = vec![server("plugin_server"), server("custom")];
    filter_codex_config_servers_shadowed_by_plugins(
        &mut config_servers,
        &[server("plugin_server")],
    );
    assert_eq!(
        config_servers
            .iter()
            .map(|server| server.name.as_str())
            .collect::<Vec<_>>(),
        vec!["custom"]
    );
}

#[test]
fn codex_plugin_probe_keeps_manifest_identity() {
    let current = McpServerRecord {
        agent: AgentKind::Codex,
        name: "server".to_string(),
        scope: "global".to_string(),
        transport: "stdio".to_string(),
        enabled: true,
        status: "configured".to_string(),
        path: PathBuf::from("/tmp/.codex/plugins/cache/demo/server/1/.mcp.json"),
        trust_hash: "hash".to_string(),
        probe_cache_version: 0,
        probe_state: McpProbeState::Unknown,
        server_path: vec!["mcpServers".to_string()],
        read_only_reason: Some(CODEX_PLUGIN_READ_ONLY_REASON.to_string()),
        server_name: Some("server".to_string()),
        server_title: Some("Plugin".to_string()),
        server_version: Some("1".to_string()),
        server_description: Some("Plugin description".to_string()),
        server_website_url: Some("https://example.com".to_string()),
        probe_error: None,
        icons: Vec::new(),
        tools: Vec::new(),
    };
    let mut probed = current.clone();
    probed.server_name = Some("rmcp".to_string());
    probed.server_title = None;
    probed.server_version = Some("1.5.0".to_string());

    let normalized = preserve_codex_plugin_identity(&current, probed);

    assert_eq!(normalized.server_name.as_deref(), Some("server"));
    assert_eq!(normalized.server_title.as_deref(), Some("Plugin"));
    assert_eq!(normalized.server_version.as_deref(), Some("1"));
    assert_eq!(
        normalized.server_description.as_deref(),
        Some("Plugin description")
    );
}

#[test]
fn scans_codex_session_end_hooks() {
    let root = temp_dir();
    let hooks_path = root.join("hooks.json");
    fs::create_dir_all(&root).expect("create hook root");
    fs::write(
        &hooks_path,
        r#"{
  "hooks": {
    "SessionEnd": [
      { "hooks": [{ "type": "command", "command": "cleanup" }] }
    ]
  }
}"#,
    )
    .expect("write SessionEnd hooks");

    let trust_hash = crate::fsutil::sha256_file(&hooks_path).expect("hash hooks");
    let mut hooks = Vec::new();
    let mut warnings = Vec::new();
    assert!(parse_codex_hook_file(
        &hooks_path,
        &trust_hash,
        &mut hooks,
        &mut warnings,
    ));

    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0].event, "SessionEnd");
    assert_eq!(hooks[0].command.as_deref(), Some("cleanup"));
    assert_eq!(hooks[0].matcher, None);
    assert_eq!(
        hooks[0].provider_current_hash.as_deref(),
        hook_current_hash("SessionEnd", None, "cleanup", 1, false, None, None).as_deref()
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn codex_policy_update_preserves_unrelated_yaml_formatting() {
    let before = "interface:\n  display_name: \"Wait What\"\n  short_description: \"Re-pitch that — simpler, with the context I'm missing\"\npolicy:\n  allow_implicit_invocation: false\n";
    let expected = "interface:\n  display_name: \"Wait What\"\n  short_description: \"Re-pitch that — simpler, with the context I'm missing\"\npolicy:\n  allow_implicit_invocation: true\n";

    assert_eq!(
        render_codex_policy(Some(before), SkillVisibility::Auto).unwrap(),
        expected
    );
    assert_eq!(
        render_codex_policy(Some(expected), SkillVisibility::Manual).unwrap(),
        before
    );
}

#[test]
fn codex_merge_normalizes_only_visibility_policy() {
    let base = "interface:\n  display_name: \"Better Typography\"\n  short_description: \"Web typography from fonts to spacing and wrapping\"\npolicy:\n  allow_implicit_invocation: true\n";
    let local = "interface:\n  display_name: \"Better Typography\"\n  short_description: \"Web typography from fonts to spacing and wrapping\"\npolicy:\n  allow_implicit_invocation: false\n";
    let incoming = "interface:\n  display_name: \"Better Typography\"\n  short_description: \"Fonts, type scales, spacing and wrapping\"\npolicy:\n  allow_implicit_invocation: true\n";

    let (normalized_local, normalized_base, normalized_incoming) = CodexProvider
        .normalize_skill_file_for_merge(
            "agents/openai.yaml",
            Some(local),
            Some(base),
            Some(incoming),
            SkillVisibility::Manual,
        )
        .expect("Codex provider file");

    assert_eq!(normalized_local, normalized_base);
    let normalized_incoming = normalized_incoming.expect("incoming Codex provider file");
    assert!(normalized_incoming.contains("Fonts, type scales, spacing and wrapping"));
    assert!(normalized_incoming.contains("allow_implicit_invocation: false"));
}

#[test]
fn codex_policy_update_adds_missing_policy_without_reformatting_existing_yaml() {
    let before = "interface:\n  display_name: \"Wait What\"\n";
    let expected =
        "interface:\n  display_name: \"Wait What\"\npolicy:\n  allow_implicit_invocation: false\n";

    assert_eq!(
        render_codex_policy(Some(before), SkillVisibility::Manual).unwrap(),
        expected
    );
}

#[test]
fn codex_skill_config_update_preserves_crlf_line_endings() {
    let before = "# keep\r\n[other]\r\nvalue = 'keep'\r\n";
    let after =
        super::render_codex_skill_config(before, std::path::Path::new("/tmp/demo/SKILL.md"), true)
            .unwrap();

    assert!(after.contains("value = 'keep'\r\n"));
    assert!(after.contains("enabled = true\r\n"));
    assert!(!after.replace("\r\n", "").contains('\n'));
}

#[test]
fn codex_skill_config_rewrite_removes_stale_legacy_entry() {
    let root = temp_dir();
    let legacy_root = root.join(".codex/skills");
    let canonical_root = root.join(".agents/skills");
    let legacy_file = legacy_root.join("bugfix-loop/SKILL.md");
    let canonical_file = canonical_root.join("bugfix-loop/SKILL.md");
    fs::create_dir_all(canonical_file.parent().expect("canonical parent"))
        .expect("create canonical skill");
    fs::write(&canonical_file, "---\nname: bugfix-loop\n---\n").expect("write skill");
    let before = format!(
        "[[skills.config]]\npath = {:?}\nenabled = true\n\n[[skills.config]]\npath = {:?}\nenabled = false\n",
        legacy_file.display().to_string(),
        canonical_file.display().to_string(),
    );

    let after = super::rewrite_codex_skill_config_paths(&before, &legacy_root, &canonical_root)
        .expect("rewrite Codex skill config");
    let value = toml::from_str::<TomlValue>(&after).expect("parse rewritten config");
    let configs = value
        .get("skills")
        .and_then(|skills| skills.get("config"))
        .and_then(TomlValue::as_array)
        .expect("rewritten skill config entries");
    let canonical_path = canonical_file.to_string_lossy().into_owned();
    assert_eq!(configs.len(), 1);
    assert_eq!(
        configs[0].get("path").and_then(TomlValue::as_str),
        Some(canonical_path.as_str())
    );
    assert_eq!(
        configs[0].get("enabled").and_then(TomlValue::as_bool),
        Some(false)
    );
    assert!(!after.contains(legacy_file.to_string_lossy().as_ref()));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn reuses_codex_file_mcp_oauth_token_for_matching_server() {
    let root = temp_dir();
    let codex_home = root.join(".codex");
    fs::create_dir_all(&codex_home).expect("create Codex home");
    fs::write(
        codex_home.join(".credentials.json"),
        r#"{
  "figma|credential-key": {
    "server_name": "figma",
    "server_url": "https://mcp.figma.com/mcp",
    "client_id": "client",
    "access_token": "access-token"
  }
}"#,
    )
    .expect("write OAuth credentials");

    assert_eq!(
        super::load_codex_mcp_file_token_from_home(
            &codex_home,
            "figma",
            "https://mcp.figma.com/mcp",
        )
        .as_deref(),
        Some("access-token")
    );
    assert!(
        super::load_codex_mcp_file_token_from_home(
            &codex_home,
            "other",
            "https://mcp.figma.com/mcp",
        )
        .is_none()
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn caches_codex_mcp_access_token_lookup_result() {
    let key = CodexMcpAccessTokenCacheKey {
        store: CodexMcpOAuthStore::Keyring,
        name: format!("cache-test-{}", std::process::id()),
        url: "https://cache-test.invalid/mcp".to_string(),
    };
    CODEX_MCP_ACCESS_TOKEN_CACHE
        .lock()
        .expect("lock Codex MCP credential cache")
        .remove(&key);

    let lookups = std::cell::Cell::new(0);
    let first = load_codex_mcp_access_token_cached(key.clone(), || {
        lookups.set(lookups.get() + 1);
        Some("cached-token".to_string())
    });
    let second = load_codex_mcp_access_token_cached(key.clone(), || {
        lookups.set(lookups.get() + 1);
        Some("unexpected-second-token".to_string())
    });

    assert_eq!(first.as_deref(), Some("cached-token"));
    assert_eq!(second.as_deref(), Some("cached-token"));
    assert_eq!(lookups.get(), 1);
    CODEX_MCP_ACCESS_TOKEN_CACHE
        .lock()
        .expect("lock Codex MCP credential cache")
        .remove(&key);
}

#[cfg(target_os = "macos")]
#[test]
fn parses_codex_mcp_keyring_token_from_batch_item() {
    let serialized = serde_json::json!({
        "server_name": "figma",
        "url": "https://mcp.figma.com/mcp",
        "token_response": { "access_token": "access-token" }
    })
    .to_string();

    assert_eq!(
        super::parse_codex_mcp_keyring_token("figma", "https://mcp.figma.com/mcp", &serialized,)
            .as_deref(),
        Some("access-token")
    );
}

#[test]
fn ownership_uses_actual_lock_and_discovers_custom_session_roots() {
    use crate::providers::{AgentProvider, ProviderContext};
    let root = std::env::temp_dir().join(format!(
        "tendi-ownership-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let source = root.join("sessions");
    let directory = root.join("thread-writer-locks");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join("live-thread.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let ctx = ProviderContext::new(&root);
    let mut processes = crate::session_ownership::processes::Processes::default();
    let provider = super::CodexProvider;
    let identity = crate::session_ownership::HeldSession {
        agent: AgentKind::Codex,
        id: "live-thread".into(),
    };
    assert!(
        !provider
            .held_sessions(&ctx, &[source.clone()], &mut processes)
            .unwrap()
            .contains(&identity)
    );
    file.try_lock().unwrap();
    assert!(
        provider
            .held_sessions(&ctx, &[source.clone()], &mut processes)
            .unwrap()
            .contains(&identity)
    );
    file.unlock().unwrap();
    assert!(
        !provider
            .held_sessions(&ctx, &[source], &mut processes)
            .unwrap()
            .contains(&identity)
    );
    drop(file);
    fs::remove_dir_all(root).unwrap();
}

fn release_test_session(path: PathBuf) -> crate::sessions::SessionRecord {
    crate::sessions::SessionRecord {
        id: "live-thread".to_string(),
        agent: AgentKind::Codex,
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
}

#[test]
fn release_leaves_the_current_process_running_when_it_holds_the_lock() {
    let root = temp_dir();
    let session_path = root.join("sessions/live-thread.jsonl");
    fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    fs::write(&session_path, "").unwrap();
    let session = release_test_session(session_path);
    let lock_path = super::codex_thread_writer_lock_path(&session.path, &session.id).unwrap();
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    file.try_lock().unwrap();
    let error = CodexProvider
        .release_held_session(&ProviderContext::new(&root), &session)
        .unwrap_err();
    assert!(error.to_string().contains("could not be released"));
    file.unlock().unwrap();
    drop(file);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn release_stops_the_process_holding_the_thread_lock() {
    let root = temp_dir();
    let session_path = root.join("sessions/live-thread.jsonl");
    fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    fs::write(&session_path, "").unwrap();
    let session = release_test_session(session_path);
    let lock_path = super::codex_thread_writer_lock_path(&session.path, &session.id).unwrap();
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
    let child = std::process::Command::new("/usr/bin/perl")
        .arg("-e")
        .arg("use Fcntl qw(:flock); open my $f, '>>', $ARGV[0] or die $!; flock($f, LOCK_EX) or die $!; sleep 30;")
        .arg(&lock_path)
        .spawn()
        .expect("spawn thread lock holder");
    struct KillOnDrop(Option<std::process::Child>);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let mut child = KillOnDrop(Some(child));
    let observed = crate::session_ownership::processes::wait_for(Duration::from_secs(2), || {
        super::active_session_writer(&session)
            .ok()
            .is_some_and(|writer| writer.is_some())
    });
    assert!(observed, "thread lock should be visible");
    CodexProvider
        .release_held_session(&ProviderContext::new(&root), &session)
        .unwrap();
    let status = child.0.take().unwrap().wait().unwrap();
    assert!(!status.success());
    assert!(super::active_session_writer(&session).unwrap().is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn codex_plugin_skill_config_reads_and_writes_name_selector_and_prunes_stale_version_paths() {
    let root = temp_dir();
    let codex_home = root.join(".codex");
    let skill_dir = codex_home.join(
        "plugins/cache/openai-primary-runtime/spreadsheets/26.1130.10127/skills/spreadsheets",
    );
    let skill_file = skill_dir.join("SKILL.md");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(&skill_file, "---\nname: Spreadsheets\n---\n").unwrap();

    let identity = super::codex_plugin_skill_identity(&codex_home, &skill_dir, None)
        .expect("plugin skill identity");
    assert_eq!(identity.selector_name, "spreadsheets:Spreadsheets");

    // 1. Read side recognizes native `name = "spreadsheets:Spreadsheets"` across versions.
    let config_path = codex_home.join("config.toml");
    let before = format!(
        r#"[[skills.config]]
enabled = false
name = "spreadsheets:Spreadsheets"

[[skills.config]]
path = "{old_v1}"
enabled = true

[[skills.config]]
path = "{old_v2}"
enabled = false

[[skills.config]]
path = "{other_skill}"
enabled = true
"#,
        old_v1 = codex_home
            .join("plugins/cache/openai-primary-runtime/spreadsheets/26.805.11740/skills/spreadsheets/SKILL.md")
            .display(),
        old_v2 = codex_home
            .join("plugins/cache/openai-primary-runtime/spreadsheets/26.1020.11618/skills/spreadsheets/SKILL.md")
            .display(),
        other_skill = root.join(".agents/skills/pr/SKILL.md").display(),
    );
    fs::write(&config_path, &before).unwrap();

    assert_eq!(
        super::codex_skill_enabled_for_path(
            &config_path,
            &skill_file,
            Some(&identity.selector_name),
        ),
        Some(false)
    );

    // 2. Write side updates `name = "spreadsheets:Spreadsheets"` and prunes stale version paths.
    let after = super::render_codex_skill_config_with_plugin(
        &before,
        &skill_file,
        Some((&codex_home, &identity)),
        false,
    )
    .unwrap();
    assert!(after.contains("name = \"spreadsheets:Spreadsheets\""));
    assert!(after.contains("enabled = false"));
    assert!(!after.contains("26.805.11740"));
    assert!(!after.contains("26.1020.11618"));
    assert!(!after.contains("26.1130.10127"));
    assert!(after.contains(".agents/skills/pr/SKILL.md"));

    // 3. Re-enabling flips the same name selector to enabled = true without adding a path entry.
    let reenabled = super::render_codex_skill_config_with_plugin(
        &after,
        &skill_file,
        Some((&codex_home, &identity)),
        true,
    )
    .unwrap();
    fs::write(&config_path, &reenabled).unwrap();
    assert_eq!(
        super::codex_skill_enabled_for_path(
            &config_path,
            &skill_file,
            Some(&identity.selector_name),
        ),
        Some(true)
    );
    assert!(!reenabled.contains("26.1130.10127"));

    let _ = fs::remove_dir_all(root);
}
