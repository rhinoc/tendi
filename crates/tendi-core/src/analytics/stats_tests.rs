use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use chrono::NaiveDate;

use super::*;
use crate::{
    ScopeKey,
    analytics::{
        AnalyticsCallUsage, AnalyticsParserState, AnalyticsProjectIdentity, AnalyticsResponseUsage,
        AnalyticsRun, AnalyticsRunContribution, AnalyticsSkillCall, AnalyticsToolCall,
        SessionAnalytics, SessionAnalyticsOverviewDay, SessionAnalyticsOverviewModel,
        SessionAnalyticsOverviewRecord, SessionAnalyticsRecord,
    },
    sessions::SessionRecord,
    storage::Store,
};

fn test_store(label: &str) -> (PathBuf, Store) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "tendi-stats-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let store = Store::open(root.join("test.sqlite3")).unwrap();
    (root, store)
}

fn make_usage(input: u64, cached: u64, output: u64) -> AnalyticsTokenUsage {
    AnalyticsTokenUsage {
        input_tokens: input,
        cached_input_tokens: cached,
        cache_write_input_tokens: 0,
        output_tokens: output,
        reasoning_output_tokens: 0,
        total_tokens: input + output,
    }
}

fn make_cost(usd: f64) -> AnalyticsCost {
    AnalyticsCost {
        input_usd: usd * 0.5,
        cached_input_usd: 0.0,
        cache_write_input_usd: 0.0,
        output_usd: usd * 0.5,
        total_usd: usd,
    }
}

fn make_input(
    session_id: &str,
    agent: AgentKind,
    project_path: &str,
    project_name: &str,
    days: Vec<(&str, SessionAnalyticsOverviewDay)>,
) -> StatsRecordInput {
    let mut day_map = BTreeMap::new();
    let mut first: Option<String> = None;
    let mut last: Option<String> = None;
    for (date, day) in days {
        if first.as_deref().is_none_or(|cur| date < cur) {
            first = Some(date.to_string());
        }
        if last.as_deref().is_none_or(|cur| date > cur) {
            last = Some(date.to_string());
        }
        day_map.insert(date.to_string(), day);
    }
    StatsRecordInput {
        overview: SessionAnalyticsOverviewRecord {
            session_id: session_id.to_string(),
            agent,
            session_path: PathBuf::from(format!("/tmp/{session_id}.jsonl")),
            project: Some(AnalyticsProjectIdentity {
                id: project_path.to_string(),
                name: project_name.to_string(),
            }),
            capabilities: AnalyticsCapabilities::for_agent(agent),
            model_pricing_revisions: BTreeMap::new(),
            first,
            last,
            has_activity: true,
            days: day_map,
        },
        recorded_project: Some(PathBuf::from(project_path)),
    }
}

fn make_run_contrib(
    model: &str,
    start: &str,
    end: &str,
    duration_ms: u64,
) -> AnalyticsRunContribution {
    AnalyticsRunContribution {
        run: AnalyticsRun {
            model: model.to_string(),
            start: start.to_string(),
            end: end.to_string(),
            completed: true,
        },
        duration_ms: Some(duration_ms),
        counted: true,
    }
}

#[test]
fn resolve_window_handles_all_days_since_until_and_conflicts() {
    let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();

    let all = SessionStatsOptions {
        all: true,
        days: None,
        ..Default::default()
    }
    .resolve_window(today)
    .unwrap();
    assert_eq!(all.since, None);
    assert_eq!(all.until, None);
    assert_eq!(all.days, None);

    let default_30 = SessionStatsOptions::default()
        .resolve_window(today)
        .unwrap();
    assert_eq!(
        default_30.since,
        Some(NaiveDate::from_ymd_opt(2026, 11, 18).unwrap())
    );
    assert_eq!(
        default_30.until,
        Some(NaiveDate::from_ymd_opt(2026, 12, 18).unwrap())
    );
    assert_eq!(default_30.days, Some(30));

    let explicit = SessionStatsOptions {
        since: Some("2026-01-01".to_string()),
        until: Some("2026-01-11".to_string()),
        days: None,
        ..Default::default()
    }
    .resolve_window(today)
    .unwrap();
    assert_eq!(explicit.days, Some(10));

    assert!(
        SessionStatsOptions {
            all: true,
            days: Some(30),
            ..Default::default()
        }
        .resolve_window(today)
        .is_err()
    );
    assert!(
        SessionStatsOptions {
            since: Some("2026-12-10".to_string()),
            until: Some("2026-12-10".to_string()),
            days: None,
            ..Default::default()
        }
        .resolve_window(today)
        .is_err()
    );
    assert!(
        SessionStatsOptions {
            since: Some("not-a-date".to_string()),
            days: None,
            ..Default::default()
        }
        .resolve_window(today)
        .is_err()
    );
}

#[test]
fn aggregate_session_stats_deduplicates_buckets_ranks_and_sorts_top_sessions() {
    let s1 = make_input(
        "sess-1",
        AgentKind::Codex,
        "/repo/alpha",
        "alpha",
        vec![
            (
                "2026-12-01",
                SessionAnalyticsOverviewDay {
                    usage: make_usage(1000, 400, 200),
                    cost: make_cost(1.2),
                    responses: 2,
                    runs: vec![make_run_contrib(
                        "gpt-5.4",
                        "2026-12-01T10:00:00Z",
                        "2026-12-01T10:00:10Z",
                        10_000,
                    )],
                    aborted: 1,
                    compacted: 1,
                    models: vec![SessionAnalyticsOverviewModel {
                        model: "gpt-5.4".to_string(),
                        total_tokens: 1200,
                        input_tokens: 1000,
                        cached_input_tokens: 400,
                        responses: 2,
                        cost: make_cost(1.2),
                    }],
                    tools: vec![AnalyticsCallUsage {
                        name: "shell".to_string(),
                        server: String::new(),
                        calls: 5,
                    }],
                    skills: vec![AnalyticsCallUsage {
                        name: "tendi".to_string(),
                        server: String::new(),
                        calls: 2,
                    }],
                    rate_limits: BTreeMap::new(),
                    has_response_or_run: true,
                },
            ),
            (
                "2026-12-02",
                SessionAnalyticsOverviewDay {
                    usage: make_usage(500, 100, 100),
                    cost: make_cost(0.6),
                    responses: 1,
                    runs: vec![make_run_contrib(
                        "gpt-5.4",
                        "2026-12-02T10:00:00Z",
                        "2026-12-02T10:00:05Z",
                        5_000,
                    )],
                    aborted: 0,
                    compacted: 1,
                    models: vec![SessionAnalyticsOverviewModel {
                        model: "gpt-5.4".to_string(),
                        total_tokens: 600,
                        input_tokens: 500,
                        cached_input_tokens: 100,
                        responses: 1,
                        cost: make_cost(0.6),
                    }],
                    tools: vec![AnalyticsCallUsage {
                        name: "shell".to_string(),
                        server: String::new(),
                        calls: 3,
                    }],
                    skills: vec![],
                    rate_limits: BTreeMap::new(),
                    has_response_or_run: true,
                },
            ),
        ],
    );

    let s2 = make_input(
        "sess-2",
        AgentKind::Claude,
        "/repo/beta",
        "beta",
        vec![(
            "2026-12-02",
            SessionAnalyticsOverviewDay {
                usage: make_usage(200, 0, 50),
                cost: make_cost(0.4),
                responses: 1,
                runs: vec![make_run_contrib(
                    "claude-sonnet-4",
                    "2026-12-02T12:00:00Z",
                    "2026-12-02T12:00:02Z",
                    2_000,
                )],
                aborted: 4,
                compacted: 0,
                models: vec![SessionAnalyticsOverviewModel {
                    model: "claude-sonnet-4".to_string(),
                    total_tokens: 250,
                    input_tokens: 200,
                    cached_input_tokens: 0,
                    responses: 1,
                    cost: make_cost(0.4),
                }],
                tools: vec![AnalyticsCallUsage {
                    name: "read".to_string(),
                    server: String::new(),
                    calls: 2,
                }],
                skills: vec![],
                rate_limits: BTreeMap::new(),
                has_response_or_run: true,
            },
        )],
    );

    let options = SessionStatsOptions {
        all: true,
        days: None,
        group_by: Some(SessionStatsPeriod::Month),
        top: 10,
        rank_sessions: SessionStatsSort::Aborts,
        ..Default::default()
    };
    let window = ResolvedStatsWindow {
        since: None,
        until: None,
        days: None,
    };
    let coverage = AnalyticsCoverage {
        first: Some("2026-12-01".to_string()),
        last: Some("2026-12-02".to_string()),
        total_sessions: 2,
        analyzed_sessions: 2,
        indexing_sessions: 0,
    };

    let stats = aggregate_session_stats(&[s1, s2], &options, window, coverage, Vec::new());

    // Multi-day sess-1 counts once in summary and once in the 2026-12 month bucket.
    assert_eq!(stats.summary.sessions, 2);
    assert_eq!(stats.summary.compacted, 2);
    assert_eq!(stats.summary.compacted_sessions, 1);
    assert_eq!(stats.summary.aborted, 5);
    assert_eq!(stats.summary.usage.total_tokens, 2050);

    let timeline = stats.timeline.as_ref().expect("timeline requested");
    assert_eq!(timeline.len(), 1);
    assert_eq!(timeline[0].period, "2026-12");
    assert_eq!(timeline[0].sessions, 2);

    // Ranked by aborts: sess-2 (4 aborts) comes before sess-1 (1 abort).
    assert_eq!(stats.top_sessions[0].session_id, "sess-2");
    assert_eq!(stats.top_sessions[1].session_id, "sess-1");
    assert_eq!(stats.tools[0].name, "shell");
    assert_eq!(stats.tools[0].calls, 8);
    assert_eq!(stats.skills[0].name, "tendi");
}

#[test]
fn store_session_stats_deduplicates_across_scopes_and_filters_by_cwd_and_agent() {
    let (root, store) = test_store("cross-scope");
    let scope_a = ScopeKey::new("workspace:/").unwrap();
    let scope_b = ScopeKey::new("workspace:/repo/alpha").unwrap();

    let make_record = |id: &str,
                       agent: AgentKind,
                       project_path: &str,
                       project_name: &str,
                       ts: &str,
                       tokens: u64| {
        let path = root.join(format!("{id}.jsonl"));
        let session: SessionRecord = serde_json::from_value(serde_json::json!({
            "id": id,
            "agent": agent,
            "title": id,
            "path": path,
            "project": project_path,
            "started_at": ts,
        }))
        .unwrap();
        let analytics = SessionAnalytics {
            session_id: id.to_string(),
            agent,
            session_path: path.clone(),
            project: Some(AnalyticsProjectIdentity {
                id: project_path.to_string(),
                name: project_name.to_string(),
            }),
            capabilities: Some(AnalyticsCapabilities::for_agent(agent)),
            responses: vec![AnalyticsResponseUsage {
                index: 1,
                timestamp: ts.to_string(),
                model: "gpt-5.4".to_string(),
                usage: make_usage(tokens, 0, 100),
                cumulative: make_usage(tokens, 0, 100),
            }],
            runs: vec![],
            tools: vec![AnalyticsToolCall {
                timestamp: ts.to_string(),
                name: "exec_command".to_string(),
                server: String::new(),
            }],
            skills: vec![AnalyticsSkillCall {
                timestamp: ts.to_string(),
                name: "tendi".to_string(),
            }],
            aborts: vec![ts.to_string()],
            compactions: vec![],
            limit_samples: vec![],
            malformed_lines: 0,
        };
        let record = SessionAnalyticsRecord {
            analytics,
            state: AnalyticsParserState::default(),
            file_mtime: 1,
            file_size: 10,
        };
        (session, record)
    };

    let (alpha_session, alpha_record) = make_record(
        "alpha-1",
        AgentKind::Codex,
        "/repo/alpha/sub",
        "alpha",
        "2026-12-10T10:00:00Z",
        1000,
    );
    let (beta_session, beta_record) = make_record(
        "beta-1",
        AgentKind::Claude,
        "/repo/beta",
        "beta",
        "2026-12-11T10:00:00Z",
        500,
    );

    // Save alpha into BOTH scopes AND an orphaned pre-compression path (.jsonl -> .jsonl.zst)
    // to verify cross-scope and moved/compressed path deduplication prefer the live session.
    let mut orphaned_alpha = alpha_record.clone();
    orphaned_alpha.analytics.session_path = root.join("alpha-1.old.jsonl");
    orphaned_alpha.analytics.responses[0].usage = make_usage(9999, 0, 999);
    store
        .apply_session_changes_for_scope(&scope_a, &[alpha_session.clone(), beta_session], &[])
        .unwrap();
    store
        .apply_session_changes_for_scope(&scope_b, &[alpha_session], &[])
        .unwrap();
    store
        .save_session_analytics_records_for_scope(
            &scope_a,
            &[orphaned_alpha, alpha_record.clone(), beta_record],
        )
        .unwrap();
    store
        .save_session_analytics_records_for_scope(&scope_b, &[alpha_record])
        .unwrap();

    let today = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();

    // All scopes combined: alpha-1 must NOT be counted twice.
    let all_stats = store
        .session_stats_at(
            &SessionStatsOptions {
                all: true,
                days: None,
                ..Default::default()
            },
            today,
        )
        .unwrap();
    assert_eq!(all_stats.coverage.total_sessions, 2);
    assert_eq!(all_stats.coverage.analyzed_sessions, 2);
    assert_eq!(all_stats.summary.sessions, 2);
    assert_eq!(all_stats.summary.usage.total_tokens, 1700);
    assert!(all_stats.timeline.is_none());

    // Descendant --cwd match includes /repo/alpha/sub, excludes /repo/beta.
    let cwd_stats = store
        .session_stats_at(
            &SessionStatsOptions {
                all: true,
                days: None,
                cwd: vec![PathBuf::from("/repo/alpha")],
                exact_cwd: false,
                ..Default::default()
            },
            today,
        )
        .unwrap();
    assert_eq!(cwd_stats.coverage.total_sessions, 1);
    assert_eq!(cwd_stats.summary.sessions, 1);
    assert_eq!(cwd_stats.top_sessions[0].session_id, "alpha-1");

    // Exact --cwd on /repo/alpha excludes /repo/alpha/sub.
    let exact_stats = store
        .session_stats_at(
            &SessionStatsOptions {
                all: true,
                days: None,
                cwd: vec![PathBuf::from("/repo/alpha")],
                exact_cwd: true,
                ..Default::default()
            },
            today,
        )
        .unwrap();
    assert_eq!(exact_stats.coverage.total_sessions, 0);
    assert_eq!(exact_stats.summary.sessions, 0);

    // Agent filter isolates claude only.
    let claude_stats = store
        .session_stats_at(
            &SessionStatsOptions {
                all: true,
                days: None,
                agent: Some(AgentKind::Claude),
                ..Default::default()
            },
            today,
        )
        .unwrap();
    assert_eq!(claude_stats.coverage.total_sessions, 1);
    assert_eq!(claude_stats.top_sessions[0].session_id, "beta-1");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn extract_skill_names_ignores_source_files_and_keeps_skill_directories() {
    assert!(
        crate::analytics::extract_skill_names("apps/desktop/src/components/skills/BackupView.tsx")
            .is_empty()
    );
    assert!(
        crate::analytics::extract_skill_names(
            "apps/desktop/src/components/skills/editor/SkillEditorView.tsx"
        )
        .is_empty()
    );
    assert!(
        crate::analytics::extract_skill_names("crates/tendi-core/src/skills/mod.rs").is_empty()
    );
    assert_eq!(
        crate::analytics::extract_skill_names("/Users/ryan/.agents/skills/pr/SKILL.md"),
        vec!["pr"]
    );
    assert_eq!(
        crate::analytics::extract_skill_names("/tmp/skills/foo-1.2.3/SKILL.md"),
        vec!["foo"]
    );
    assert_eq!(
        crate::analytics::extract_skill_names(
            "/Users/ryan/.codex/plugins/cache/notion/3.0.9/skills/notion-setup/SKILL.md"
        ),
        vec!["notion-setup"]
    );
}

#[test]
fn session_stats_top_is_not_capped_at_twenty_for_tools_and_skills() {
    let tools = (0..25)
        .map(|i| AnalyticsCallUsage {
            name: format!("tool-{i:02}"),
            server: String::new(),
            calls: (25 - i) as u64,
        })
        .collect();
    let skills = (0..25)
        .map(|i| AnalyticsCallUsage {
            name: format!("skill-{i:02}"),
            server: String::new(),
            calls: (25 - i) as u64,
        })
        .collect();
    let input = make_input(
        "many-tools",
        AgentKind::Codex,
        "/repo/many",
        "many",
        vec![(
            "2026-12-10",
            SessionAnalyticsOverviewDay {
                usage: make_usage(100, 0, 10),
                cost: make_cost(0.1),
                responses: 1,
                runs: vec![],
                aborted: 0,
                compacted: 0,
                models: vec![],
                tools,
                skills,
                rate_limits: BTreeMap::new(),
                has_response_or_run: true,
            },
        )],
    );
    let stats = aggregate_session_stats(
        &[input],
        &SessionStatsOptions {
            all: true,
            days: None,
            top: 25,
            ..Default::default()
        },
        ResolvedStatsWindow {
            since: None,
            until: None,
            days: None,
        },
        AnalyticsCoverage {
            first: Some("2026-12-10".to_string()),
            last: Some("2026-12-10".to_string()),
            total_sessions: 1,
            analyzed_sessions: 1,
            indexing_sessions: 0,
        },
        Vec::new(),
    );
    assert_eq!(stats.tools.len(), 25);
    assert_eq!(stats.skills.len(), 25);
}
