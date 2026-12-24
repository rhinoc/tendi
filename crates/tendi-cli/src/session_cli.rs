use super::*;
use clap::Args;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tendi_core::{
    analytics::{SessionStats, SessionStatsOptions, SessionStatsPeriod, SessionStatsSort},
    storage::{SessionRecallOptions, SessionRecallRole, SessionRecallSort},
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RoleArg {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum SortArg {
    #[default]
    Relevance,
    TimeAsc,
    TimeDesc,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum StatsPeriodArg {
    Day,
    Week,
    Month,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum StatsSortArg {
    #[default]
    Tokens,
    Cost,
    Aborts,
    Compactions,
    Duration,
    Runs,
}

#[derive(Debug, Args)]
pub struct StatsArgs {
    /// Inclusive local start date (YYYY-MM-DD).
    #[arg(long, conflicts_with_all = ["all", "days"])]
    since: Option<String>,
    /// Exclusive local end date (YYYY-MM-DD).
    #[arg(long, conflicts_with = "all")]
    until: Option<String>,
    /// Number of days ending before --until (or today inclusive). Defaults to 30.
    #[arg(long, conflicts_with_all = ["all", "since"])]
    days: Option<u32>,
    /// Include all indexed history without a date window.
    #[arg(long, conflicts_with_all = ["days", "since", "until"])]
    all: bool,
    /// Restrict to one provider.
    #[arg(long)]
    agent: Option<AgentArg>,
    /// Match the recorded project path or its descendants; repeat for historical paths.
    #[arg(long)]
    cwd: Vec<PathBuf>,
    #[arg(long, requires = "cwd")]
    cwd_exact: bool,
    /// Include a time-series breakdown grouped by day, week, or month.
    #[arg(long = "by", value_enum)]
    group_by: Option<StatsPeriodArg>,
    /// Maximum entries in byModel, byProject, tools, skills, and topSessions.
    #[arg(long, default_value_t = 20)]
    top: usize,
    /// Sort order for topSessions.
    #[arg(long, value_enum, default_value = "tokens")]
    rank_sessions: StatsSortArg,
    /// Scan and incrementally analyze unindexed/stale transcripts before querying.
    #[arg(long)]
    refresh: bool,
}

#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Match the recorded cwd or its descendants; repeat for historical paths.
    #[arg(long)]
    cwd: Vec<PathBuf>,
    #[arg(long, requires = "cwd")]
    cwd_exact: bool,
    /// Inclusive session start: YYYY-MM-DD (UTC) or RFC3339.
    #[arg(long)]
    since: Option<String>,
    /// Exclusive session start: YYYY-MM-DD (UTC) or RFC3339.
    #[arg(long)]
    until: Option<String>,
    #[arg(long)]
    agent: Option<AgentArg>,
    #[arg(long, value_enum)]
    role: Option<RoleArg>,
    /// Match the whole query as one literal phrase.
    #[arg(long)]
    phrase: bool,
    #[arg(long, value_enum, default_value = "relevance")]
    sort: SortArg,
    #[arg(long, default_value_t = 20)]
    limit: usize,
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Include full session metadata in JSON.
    #[arg(long, requires = "json")]
    full: bool,
    #[arg(long, value_delimiter = ',', requires = "json", conflicts_with = "full",
        value_parser = ["id", "agent", "title", "project", "path", "started_at", "score", "snippet", "role", "record_order"])]
    fields: Vec<String>,
    /// Explicitly scan and index before searching.
    #[arg(long)]
    refresh: bool,
}

#[derive(Debug, Args)]
pub struct TranscriptArgs {
    /// Resolve a previously indexed session; provider is inferred.
    #[arg(long)]
    session: Option<String>,
    /// Return messages containing all query words.
    #[arg(long = "match")]
    query: Option<String>,
    /// Restrict selected messages; nearby context may have other roles.
    #[arg(long = "role", value_delimiter = ',', default_value = "user,assistant", value_parser = ["user", "assistant", "tool", "context", "model_config"])]
    roles: Vec<String>,
    /// Number of matching messages (or page items with --cursor).
    #[arg(long, default_value_t = 20)]
    limit: usize,
    /// Resume at this normalized transcript item index.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Include this many neighboring items on either side of each match.
    #[arg(long, default_value_t = 0, requires = "query")]
    around: usize,
    /// Read a provider page, starting at this opaque cursor.
    #[arg(long, conflicts_with_all = ["query", "roles", "offset", "around", "all"])]
    cursor: Option<String>,
    /// Read the initial provider page and return its continuation cursor.
    #[arg(long, conflicts_with_all = ["query", "roles", "offset", "around", "all"])]
    page: bool,
    /// Read the complete transcript instead of a bounded excerpt.
    #[arg(long, conflicts_with_all = ["query", "roles", "offset", "around", "cursor"])]
    all: bool,
}

struct Progress {
    stopped: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Progress {
    fn start(stage: &'static str) -> Self {
        eprintln!("tendi: {stage}");
        Self::delayed(stage)
    }

    fn delayed(stage: &'static str) -> Self {
        let stopped = Arc::new(AtomicBool::new(false));
        let flag = stopped.clone();
        let thread = thread::spawn(move || {
            let start = Instant::now();
            while !flag.load(Ordering::Relaxed) {
                thread::park_timeout(Duration::from_secs(2));
                if !flag.load(Ordering::Relaxed) {
                    eprintln!("tendi: {stage} ({}s)", start.elapsed().as_secs());
                }
            }
        });
        Self {
            stopped,
            thread: Some(thread),
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

pub fn refresh(cwd: &Path) -> Result<serde_json::Value> {
    let started = Instant::now();
    let store = {
        let _progress = Progress::start("opening session store");
        tendi_core::storage::Store::open_default()?
    };
    let open_ms = started.elapsed().as_millis();
    let scope = workspace_scope_key(cwd)?;
    let phase = Instant::now();
    let cache = store.shared_session_scan_cache()?;
    let cache_ms = phase.elapsed().as_millis();
    let phase = Instant::now();
    let report = {
        let _progress = Progress::start("scanning provider sources with shared file cache");
        tendi_core::sessions::scan_sessions_with_additional_roots_cached(cwd, &[], &cache)?
    };
    let scan_ms = phase.elapsed().as_millis();
    let count = report.sessions.len();
    let phase = Instant::now();
    let changed = store.persist_session_scan_for_scope(&scope, &report, &cache, unix_now())?;
    let persist_ms = phase.elapsed().as_millis();
    let phase = Instant::now();
    {
        let _progress = Progress::start("publishing search index");
        refresh_session_search(&store, &scope)?;
    }
    let publish_ms = phase.elapsed().as_millis();
    let phase = Instant::now();
    let status = store.session_recall_status()?;
    let status_ms = phase.elapsed().as_millis();
    eprintln!(
        "tendi: indexed {count} sessions in {:.2}s",
        started.elapsed().as_secs_f64()
    );
    Ok(
        serde_json::json!({ "scope": scope.as_str(), "sessions": count, "changed_sessions": changed.len(),
        "elapsed_ms": started.elapsed().as_millis(), "warnings": report.warnings, "status": status,
        "timings_ms": {"open":open_ms,"cache":cache_ms,"scan":scan_ms,
            "persist":persist_ms,"publish":publish_ms,"status":status_ms} }),
    )
}

pub fn search(cwd: &Path, query: String, args: SearchArgs, json: bool) -> Result<()> {
    let options = SessionRecallOptions {
        query,
        cwd: args.cwd,
        exact_cwd: args.cwd_exact,
        since: args.since,
        until: args.until,
        agent: args.agent.map(Into::into),
        role: args.role.map(|role| match role {
            RoleArg::User => SessionRecallRole::User,
            RoleArg::Assistant => SessionRecallRole::Assistant,
            RoleArg::Tool => SessionRecallRole::Tool,
        }),
        phrase: args.phrase,
        sort: match args.sort {
            SortArg::Relevance => SessionRecallSort::Relevance,
            SortArg::TimeAsc => SessionRecallSort::TimeAsc,
            SortArg::TimeDesc => SessionRecallSort::TimeDesc,
        },
        limit: args.limit,
        offset: args.offset,
    };
    if args.refresh {
        refresh(cwd)?;
    }
    let store = {
        let _progress = Progress::delayed("opening persistent session index");
        tendi_core::storage::Store::open_default()?
    };
    anyhow::ensure!(
        store.session_recall_status()?.indexed_sessions > 0,
        "no published search index; run tendi sessions refresh (search does not scan automatically)"
    );
    let page = {
        let _progress = Progress::delayed("querying persistent session index");
        store.recall_sessions(&options)?
    };
    if json {
        let mut value = serde_json::to_value(&page)?;
        if args.full {
            value["hits"] = serde_json::Value::Array(
                page.hits
                    .iter()
                    .map(|hit| {
                        let mut value = serde_json::to_value(&hit.session)?;
                        value["score"] = hit.score.into();
                        value["snippet"] = hit.snippet.clone().into();
                        value["role"] = hit.role.clone().into();
                        value["record_order"] = hit.record_order.into();
                        Ok(value)
                    })
                    .collect::<Result<Vec<_>>>()?,
            );
        } else if !args.fields.is_empty() {
            for hit in value["hits"].as_array_mut().unwrap() {
                hit.as_object_mut()
                    .unwrap()
                    .retain(|key, _| args.fields.contains(key));
            }
        }
        println!("{}", serde_json::to_string(&value)?);
    } else {
        for hit in &page.hits {
            println!(
                "{} · {} · {} · {}\n  {}\n  {}",
                hit.started_at.as_deref().unwrap_or("unknown time"),
                hit.agent.label(),
                hit.id,
                hit.role,
                hit.project
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_default(),
                hit.snippet
            );
        }
        eprintln!(
            "tendi: {} of {} hits; persistent index, {} pending sessions",
            page.hits.len(),
            page.total,
            page.status.pending_sessions
        );
    }
    Ok(())
}

pub fn transcript(
    cwd: &Path,
    path: Option<String>,
    current: bool,
    agent: Option<AgentArg>,
    args: TranscriptArgs,
    json: bool,
) -> Result<()> {
    let (path, agent, session_id) = if current {
        let session = tendi_core::sessions::current_session(cwd, agent.map(Into::into))?;
        (
            session.path.with_context(|| {
                format!(
                    "no local transcript is available for {} session {}",
                    session.agent.label(),
                    session.id
                )
            })?,
            session.agent,
            Some(session.id),
        )
    } else if let Some(id) = args.session.as_deref() {
        let session =
            tendi_core::storage::Store::open_default()?.session_by_id(id, agent.map(Into::into))?;
        (session.path, session.agent, Some(session.id))
    } else {
        (
            PathBuf::from(path.context("transcript path is required")?),
            agent
                .context("--agent is required for an explicit path")?
                .into(),
            None,
        )
    };
    if args.all {
        if json {
            let stdout = std::io::stdout();
            let mut output = stdout.lock();
            tendi_core::transcript::write_session_transcript_json(
                &path,
                agent,
                session_id.as_deref(),
                &mut output,
            )?;
            writeln!(output)?;
        } else {
            print_transcript(
                &tendi_core::transcript::parse_session_transcript(
                    &path,
                    agent,
                    session_id.as_deref(),
                )?
                .items,
            )?;
        }
    } else if args.page || args.cursor.is_some() {
        let page = tendi_core::transcript::parse_session_transcript_page(
            &path,
            agent,
            session_id.as_deref(),
            args.cursor.as_deref(),
            Some(args.limit),
        )?;
        if json {
            println!("{}", serde_json::to_string(&page)?);
        } else {
            print_transcript(&page.items)?;
        }
    } else {
        let excerpt = tendi_core::transcript::read_session_transcript_excerpt(
            &path,
            agent,
            session_id.as_deref(),
            &tendi_core::transcript::TranscriptExcerptOptions {
                query: args.query,
                roles: args.roles,
                offset: args.offset,
                limit: args.limit,
                around: args.around,
            },
        )?;
        if json {
            println!("{}", serde_json::to_string(&excerpt)?);
        } else {
            for item in &excerpt.items {
                println!(
                    "[{}] {} · {}{}\n{}\n",
                    item.index,
                    item.item.time.as_deref().unwrap_or("unknown time"),
                    item.item.kind,
                    if item.matched { " · match" } else { "" },
                    item.item.body
                );
            }
            if let Some(offset) = excerpt.next_offset {
                eprintln!("tendi: continue with --offset {offset}");
            }
        }
    }
    Ok(())
}

pub fn stats(cwd: &Path, args: StatsArgs, json: bool) -> Result<()> {
    let days = if args.all || args.since.is_some() || args.until.is_some() {
        args.days
    } else {
        Some(args.days.unwrap_or(30))
    };
    let options = SessionStatsOptions {
        since: args.since,
        until: args.until,
        days,
        all: args.all,
        agent: args.agent.map(Into::into),
        cwd: args.cwd,
        exact_cwd: args.cwd_exact,
        group_by: args.group_by.map(|period| match period {
            StatsPeriodArg::Day => SessionStatsPeriod::Day,
            StatsPeriodArg::Week => SessionStatsPeriod::Week,
            StatsPeriodArg::Month => SessionStatsPeriod::Month,
        }),
        top: args.top,
        rank_sessions: match args.rank_sessions {
            StatsSortArg::Tokens => SessionStatsSort::Tokens,
            StatsSortArg::Cost => SessionStatsSort::Cost,
            StatsSortArg::Aborts => SessionStatsSort::Aborts,
            StatsSortArg::Compactions => SessionStatsSort::Compactions,
            StatsSortArg::Duration => SessionStatsSort::Duration,
            StatsSortArg::Runs => SessionStatsSort::Runs,
        },
    };
    if args.refresh {
        refresh_analytics(cwd, options.agent)?;
    }
    let store = {
        let _progress = Progress::delayed("opening persistent session analytics");
        tendi_core::storage::Store::open_default()?
    };
    let report = {
        let _progress = Progress::delayed("aggregating session analytics");
        store.session_stats(&options)?
    };
    if json {
        println!("{}", serde_json::to_string(&report)?);
    } else {
        print_stats(&report);
    }
    Ok(())
}

fn refresh_analytics(cwd: &Path, agent: Option<tendi_core::AgentKind>) -> Result<()> {
    let started = Instant::now();
    let store = {
        let _progress = Progress::start("opening session store");
        tendi_core::storage::Store::open_default()?
    };
    let scope = workspace_scope_key(cwd)?;
    let additional_roots = store
        .app_settings()?
        .additional_session_roots
        .into_iter()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let cache = store.shared_session_scan_cache()?;
    let report = {
        let _progress = Progress::start("scanning provider sources");
        tendi_core::sessions::scan_sessions_with_additional_roots_cached(
            cwd,
            &additional_roots,
            &cache,
        )?
    };
    let _ = store.persist_session_scan_for_scope(&scope, &report, &cache, unix_now())?;
    let targets: Vec<_> = report
        .sessions
        .into_iter()
        .filter(|session| agent.is_none_or(|expected| session.agent == expected))
        .collect();
    let refresh_report = {
        let _progress = Progress::start("analyzing session transcripts");
        store.refresh_session_analytics_for_scope_with_progress(&scope, &targets, |_| {})?
    };
    eprintln!(
        "tendi: analyzed {} sessions ({} parsed, {} appended, {} skipped, {} failed) in {:.2}s",
        refresh_report.total,
        refresh_report.parsed,
        refresh_report.appended,
        refresh_report.skipped,
        refresh_report.failed,
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

fn format_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000_000 {
        format!("{:.2}B", tokens as f64 / 1_000_000_000.0)
    } else if tokens >= 1_000_000 {
        format!("{:.2}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

fn format_duration_ms(ms: u64) -> String {
    let secs = ms / 1000;
    if secs >= 3600 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

fn print_stats(report: &SessionStats) {
    let window_label = match (&report.window.since, &report.window.until) {
        (Some(since), Some(until)) => format!("{since} .. <{until}"),
        (Some(since), None) => format!("{since} .."),
        (None, Some(until)) => format!(".. <{until}"),
        (None, None) => "all".to_string(),
    };
    let s = &report.summary;
    let cache_rate = if s.usage.input_tokens > 0 {
        (s.usage.cached_input_tokens as f64 / s.usage.input_tokens as f64) * 100.0
    } else {
        0.0
    };
    println!("Window: {window_label}");
    println!(
        "Coverage: {} analyzed / {} total ({} unindexed, {} .. {})",
        report.coverage.analyzed_sessions,
        report.coverage.total_sessions,
        report.coverage.indexing_sessions,
        report.coverage.first.as_deref().unwrap_or("-"),
        report.coverage.last.as_deref().unwrap_or("-"),
    );
    println!(
        "Summary: {} sessions · {} runs ({} completed, {} unclosed) · {} responses · {}",
        s.sessions,
        s.runs.started,
        s.runs.completed,
        s.runs.unclosed,
        s.responses,
        format_duration_ms(s.runs.total_ms),
    );
    println!(
        "Tokens: {} total ({} in / {} cached [{cache_rate:.1}%] / {} out) · Cost: ${:.2}",
        format_tokens(s.usage.total_tokens),
        format_tokens(s.usage.input_tokens),
        format_tokens(s.usage.cached_input_tokens),
        format_tokens(s.usage.output_tokens),
        s.cost.total_usd,
    );
    println!(
        "Friction: {} aborts ({:.1}%) · {} compactions across {} sessions",
        s.aborted,
        s.aborted_rate * 100.0,
        s.compacted,
        s.compacted_sessions,
    );

    if !report.by_agent.is_empty() {
        println!("\nBy Agent:");
        for row in &report.by_agent {
            println!(
                "  {:<12} {:>6} sess  {:>7} runs  {:>8} tok  {:>8}  ${:<8.2}  aborts={} compactions={}",
                row.agent.label(),
                row.sessions,
                row.runs,
                format_tokens(row.usage.total_tokens),
                format_duration_ms(row.total_ms),
                row.cost.total_usd,
                row.aborted,
                row.compacted,
            );
        }
    }

    if !report.by_project.is_empty() {
        let mut name_counts = std::collections::HashMap::<&str, usize>::new();
        for row in &report.by_project {
            *name_counts.entry(row.name.as_str()).or_default() += 1;
        }
        println!("\nTop Projects:");
        for row in &report.by_project {
            let label = if name_counts.get(row.name.as_str()).copied().unwrap_or(0) > 1 {
                let path = Path::new(&row.id);
                path.parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|parent| parent.to_str())
                    .map(|parent| format!("{parent}/{}", row.name))
                    .unwrap_or_else(|| row.id.clone())
            } else {
                row.name.clone()
            };
            println!(
                "  {:<28} {:>5} sess  {:>6} runs  {:>8} tok  ${:<8.2}  aborts={} compactions={}",
                label,
                row.sessions,
                row.runs,
                format_tokens(row.usage.total_tokens),
                row.cost.total_usd,
                row.aborted,
                row.compacted,
            );
        }
    }

    if !report.by_model.is_empty() {
        println!("\nTop Models:");
        for row in &report.by_model {
            println!(
                "  {:<36} {:>6} runs  {:>8} tok  ${:.2}",
                row.model,
                row.runs,
                format_tokens(row.total_tokens),
                row.cost.total_usd,
            );
        }
    }

    if !report.tools.is_empty() {
        println!("\nTop Tools:");
        for row in &report.tools {
            let label = if row.server.is_empty() {
                row.name.clone()
            } else {
                format!("{}:{}", row.server, row.name)
            };
            println!(
                "  {:<36} {:>7} calls  {:>5} sess  ({:.1}%)",
                label,
                row.calls,
                row.sessions,
                row.share * 100.0,
            );
        }
    }

    if !report.skills.is_empty() {
        println!("\nTop Skills:");
        for row in &report.skills {
            println!(
                "  {:<36} {:>7} calls  {:>5} sess  ({:.1}%)",
                row.name,
                row.calls,
                row.sessions,
                row.share * 100.0,
            );
        }
    }

    if !report.top_sessions.is_empty() {
        println!("\nTop Sessions:");
        for row in &report.top_sessions {
            println!(
                "  {} · {:<11} {:>8} tok  ${:<7.2}  runs={:<4} aborts={:<3} compactions={:<3}  {}",
                row.session_id,
                row.agent.label(),
                format_tokens(row.usage.total_tokens),
                row.cost.total_usd,
                row.runs,
                row.aborted,
                row.compacted,
                row.project.as_deref().unwrap_or("-"),
            );
        }
    }

    if let Some(timeline) = report.timeline.as_ref()
        && !timeline.is_empty()
    {
        println!("\nTimeline:");
        for row in timeline {
            println!(
                "  {:<10} {:>5} sess  {:>6} runs  {:>8} tok  ${:<8.2}  aborts={} compactions={}",
                row.period,
                row.sessions,
                row.runs,
                format_tokens(row.usage.total_tokens),
                row.cost.total_usd,
                row.aborted,
                row.compacted,
            );
        }
    }

    for warning in &report.warnings {
        eprintln!("tendi warning: {warning}");
    }
}
