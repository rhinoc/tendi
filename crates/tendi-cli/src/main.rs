use std::{
    env,
    io::{IsTerminal, Read, Write},
    net::{TcpStream, ToSocketAddrs},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use tendi_core::{
    ScanReport,
    generated::runtime_contract::{AgentKind as RuntimeAgentKind, JsonRpcRequest},
    rules::{LegacyRuleRecord, LegacyRuleScan},
};

#[path = "generated/runtime_client.rs"]
mod runtime_client;
use runtime_client::RuntimeClient;

mod session_cli;

#[derive(Debug, Parser)]
#[command(name = "tendi", version, about = "Local agent control plane")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Remove local database storage so Tendi can create a fresh database.
    Reset {
        #[arg(long)]
        yes: bool,
    },
    Scan {
        #[arg(long)]
        json: bool,
    },
    Agents {
        #[command(subcommand)]
        command: ListCommand,
    },
    Skills {
        #[command(subcommand)]
        command: SkillCommand,
    },
    Setup {
        #[command(subcommand)]
        command: SetupCommand,
    },
    Sessions {
        #[command(subcommand)]
        command: SessionCommand,
    },
    Rules {
        #[command(subcommand)]
        command: ListCommand,
    },
    Hooks {
        #[command(subcommand)]
        command: ListCommand,
    },
    Mcp {
        #[command(subcommand)]
        command: ListCommand,
    },
    Assistant {
        #[command(subcommand)]
        command: AssistantCommand,
    },
}

#[derive(Debug, Subcommand)]
enum AssistantCommand {
    Ask {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SkillCommand {
    Guide {
        #[arg(long)]
        json: bool,
    },
    NormalizeGitSourceVersions,
    List {
        #[arg(long)]
        json: bool,
    },
    Targets {
        #[arg(long)]
        json: bool,
    },
    Sync {
        #[command(subcommand)]
        command: BackupCommand,
    },
    Add {
        source: String,
        #[arg(long = "to", default_value = "shared")]
        to: tendi_core::SkillTarget,
        #[arg(long, default_value = "global")]
        scope: tendi_core::SkillInstallScope,
        #[arg(long = "skill")]
        skills: Vec<String>,
        #[arg(long)]
        list: bool,
        #[arg(long)]
        copy: bool,
        #[arg(long)]
        overwrite: bool,
        #[arg(long, value_enum, default_value = "auto")]
        visibility: VisibilityArg,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
    Restore {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    Set {
        pattern: String,
        #[arg(long)]
        visibility: VisibilityArg,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    Wrap {
        name: String,
        #[arg(long = "from")]
        pattern: String,
        #[arg(long, default_value_t = true, action = ArgAction::Set)]
        manual_children: bool,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    Updates {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        check: bool,
    },
    Update {
        pattern: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
    Link {
        source: String,
        #[arg(long)]
        to: tendi_core::SkillTarget,
        #[arg(long, default_value = "global")]
        scope: tendi_core::SkillInstallScope,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum BackupCommand {
    Configure {
        remote_url: String,
        #[arg(long)]
        checkout: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Run {
        #[arg(long)]
        json: bool,
    },
    Pull {
        #[arg(long = "to", default_value = "shared")]
        to: tendi_core::SkillTarget,
        #[arg(long, default_value = "global")]
        scope: tendi_core::SkillInstallScope,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long, value_enum)]
        conflict: Option<BackupRestoreConflictArg>,
        #[arg(long)]
        json: bool,
    },
    Versions {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },
    Restore {
        revision: String,
        #[arg(long = "skill")]
        skills: Vec<String>,
        #[arg(long = "to", default_value = "shared")]
        to: tendi_core::SkillTarget,
        #[arg(long, default_value = "global")]
        scope: tendi_core::SkillInstallScope,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long, value_enum)]
        conflict: Option<BackupRestoreConflictArg>,
        #[arg(long)]
        json: bool,
    },
    Add {
        path: std::path::PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Disconnect {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BackupRestoreConflictArg {
    Skip,
    Replace,
    KeepBoth,
}

impl BackupRestoreConflictArg {
    fn action(self) -> &'static str {
        match self {
            Self::Skip => "skip",
            Self::Replace => "replace",
            Self::KeepBoth => "keep-both",
        }
    }
}

#[derive(Debug, Subcommand)]
enum SetupCommand {
    Skills {
        #[arg(long = "to", default_value = "shared")]
        to: AgentArg,
        #[arg(long)]
        overwrite: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SessionCommand {
    /// Identify the session that invoked Tendi.
    Current {
        #[arg(long)]
        agent: Option<AgentArg>,
        #[arg(long)]
        json: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Search {
        query: String,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        options: session_cli::SearchArgs,
    },
    /// Scan provider sources and update the persistent search index.
    Refresh {
        #[arg(long)]
        json: bool,
    },
    Transcript {
        #[arg(required_unless_present_any = ["current", "session"], conflicts_with_all = ["current", "session"])]
        path: Option<String>,
        #[arg(long, conflicts_with = "session")]
        current: bool,
        #[arg(long, required_unless_present_any = ["current", "session"])]
        agent: Option<AgentArg>,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        options: session_cli::TranscriptArgs,
    },
}

#[derive(Debug, Subcommand)]
enum ListCommand {
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum VisibilityArg {
    Auto,
    Manual,
    Off,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum AgentArg {
    Codex,
    Cursor,
    Claude,
    Antigravity,
    Shared,
}

impl From<AgentArg> for tendi_core::AgentKind {
    fn from(value: AgentArg) -> Self {
        match value {
            AgentArg::Codex => tendi_core::AgentKind::Codex,
            AgentArg::Cursor => tendi_core::AgentKind::Cursor,
            AgentArg::Claude => tendi_core::AgentKind::Claude,
            AgentArg::Antigravity => tendi_core::AgentKind::Antigravity,
            AgentArg::Shared => tendi_core::AgentKind::Shared,
        }
    }
}

fn runtime_agent_kind(agent: tendi_core::AgentKind) -> RuntimeAgentKind {
    match agent {
        tendi_core::AgentKind::Codex => RuntimeAgentKind::Codex,
        tendi_core::AgentKind::Cursor => RuntimeAgentKind::Cursor,
        tendi_core::AgentKind::Claude => RuntimeAgentKind::Claude,
        tendi_core::AgentKind::Antigravity => RuntimeAgentKind::Antigravity,
        tendi_core::AgentKind::Shared => RuntimeAgentKind::Shared,
        tendi_core::AgentKind::Unknown => RuntimeAgentKind::Unknown,
    }
}

impl From<VisibilityArg> for tendi_core::SkillVisibility {
    fn from(value: VisibilityArg) -> Self {
        match value {
            VisibilityArg::Auto => tendi_core::SkillVisibility::Auto,
            VisibilityArg::Manual => tendi_core::SkillVisibility::Manual,
            VisibilityArg::Off => tendi_core::SkillVisibility::Off,
        }
    }
}

fn runtime_visibility(
    value: VisibilityArg,
) -> tendi_core::generated::runtime_contract::SkillVisibility {
    match value {
        VisibilityArg::Auto => tendi_core::generated::runtime_contract::SkillVisibility::Auto,
        VisibilityArg::Manual => tendi_core::generated::runtime_contract::SkillVisibility::Manual,
        VisibilityArg::Off => tendi_core::generated::runtime_contract::SkillVisibility::Off,
    }
}

fn runtime_scope(value: tendi_core::SkillInstallScope) -> &'static str {
    match value {
        tendi_core::SkillInstallScope::Global => "global",
        tendi_core::SkillInstallScope::Project => "project",
    }
}

fn ensure_projection<T, Ready, Refresh>(
    store: &tendi_core::storage::Store,
    domain: &str,
    ready: Ready,
    mut refresh: Refresh,
) -> Result<T>
where
    Ready: Fn() -> Result<Option<T>>,
    Refresh: FnMut() -> Result<T>,
{
    for _ in 0..100 {
        if let Some(value) = ready()? {
            return Ok(value);
        }
        let key = if domain == "skills" {
            tendi_core::coordination::shared_projection_key(domain)
        } else {
            tendi_core::coordination::projection_key(domain, &env::current_dir()?)
        };
        if let Some(_lease) =
            tendi_core::coordination::ResourceLease::try_acquire(store.path(), &key)?
        {
            if let Some(value) = ready()? {
                return Ok(value);
            }
            return refresh();
        }
        thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("timed out waiting for another projection refresh")
}

fn workspace_scope_key(cwd: &std::path::Path) -> Result<tendi_core::ScopeKey> {
    tendi_core::ScopeKey::new(format!(
        "workspace:{}",
        tendi_core::storage::canonical_workspace_root(cwd).display()
    ))
    .map_err(|error| anyhow::anyhow!(error))
}

/// Only projection preparation is retryable. Filesystem/Git mutations must
/// finish before entering this boundary, and must never be replayed on CAS loss.
fn refresh_projection<T>(
    store: &tendi_core::storage::Store,
    cwd: &std::path::Path,
    domain: &str,
    mut scan: impl FnMut() -> Result<T>,
    mut publish: impl FnMut(&T, tendi_core::Revision) -> Result<bool>,
) -> Result<T> {
    let scope = workspace_scope_key(cwd)?;
    for _ in 0..8 {
        let revision = store
            .projection_head(&scope, domain)?
            .map(|head| head.revision)
            .unwrap_or(tendi_core::Revision::ZERO);
        let scanned = scan()?;
        if publish(&scanned, revision)? {
            return Ok(scanned);
        }
    }
    anyhow::bail!("{domain} projection changed during refresh; refresh remains pending")
}

fn refresh_backup_inventory(
    store: &tendi_core::storage::Store,
    cwd: &std::path::Path,
) -> Result<()> {
    let config = store
        .skill_backup_config()?
        .context("skill backup is not configured")?;
    let project_roots = store
        .list_projects()?
        .into_iter()
        .map(|project| project.root_path)
        .collect::<Vec<_>>();
    if config.contents.skills.enabled {
        refresh_projection(
            store,
            cwd,
            "skills",
            || {
                tendi_core::skills::scan_skills_for_project_roots_with_store(
                    cwd,
                    store,
                    &project_roots,
                )
            },
            |scan, revision| store.save_skills_for_workspace_if_revision(cwd, scan, revision),
        )?;
    }
    if config.contents.mcp.enabled {
        refresh_projection(
            store,
            cwd,
            "mcp",
            || tendi_core::mcp::scan_mcp_for_project_roots(cwd, &project_roots),
            |scan, revision| store.save_mcp_for_workspace_if_revision(cwd, scan, revision),
        )?;
    }
    if config.contents.rules.enabled {
        refresh_projection(
            store,
            cwd,
            "rules",
            || tendi_core::rules::scan_rules_for_project_roots(cwd, &project_roots),
            |scan, revision| store.save_rules_for_workspace_if_revision(cwd, scan, revision),
        )?;
    }
    if config.contents.hooks.enabled {
        refresh_projection(
            store,
            cwd,
            "hooks",
            || tendi_core::hooks::scan_hooks(cwd),
            |scan, revision| store.save_hooks_for_workspace_if_revision(cwd, scan, revision),
        )?;
    }
    Ok(())
}

fn refresh_session_search(
    store: &tendi_core::storage::Store,
    scope: &tendi_core::ScopeKey,
) -> Result<()> {
    for _ in 0..100 {
        let (_, errors, pending) = store
            .refresh_pending_session_search_for_scope(scope)
            .context("session metadata was saved, but the search index is not ready")?;
        if !errors.is_empty() {
            anyhow::bail!(
                "session metadata was saved, but search indexing failed: {}",
                errors.join("; ")
            );
        }
        if !pending {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!("session metadata was saved; search indexing is still pending")
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn try_daemon_request<Response, Build, Decode>(
    cwd: &std::path::Path,
    build: Build,
    decode: Decode,
) -> Result<Option<Response>>
where
    Build: FnOnce(&mut RuntimeClient) -> Result<JsonRpcRequest>,
    Decode: FnOnce(&serde_json::Value, serde_json::Value) -> Result<Response>,
{
    let address = env::var("TENDI_DAEMON_ADDR").unwrap_or_else(|_| "127.0.0.1:5189".to_string());
    let health = match daemon_http_json(&address, "GET", "/health", None) {
        Ok(Some(value)) => value,
        Ok(None) => return Ok(None),
        Err(error) => return Err(error),
    };
    let expected_cwd = tendi_core::storage::canonical_workspace_root(cwd)
        .display()
        .to_string();
    let daemon_cwd = health.get("cwd").and_then(serde_json::Value::as_str);
    if health.get("ok") != Some(&serde_json::Value::Bool(true))
        || health.get("protocolVersion") != Some(&serde_json::json!(2))
        || health.get("schemaVersion") != Some(&serde_json::json!(1))
        || daemon_cwd != Some(&expected_cwd)
    {
        return Ok(None);
    }

    let mut runtime_client = RuntimeClient::new();
    let request = build(&mut runtime_client)?;
    let request_id = request.id.clone();
    let request = serde_json::to_vec(&request)?;
    let Some(response) = daemon_http_json(&address, "POST", "/v1/rpc", Some(request))? else {
        return Ok(None);
    };
    Ok(Some(decode(&request_id, response)?))
}

macro_rules! try_daemon_json {
    ($cwd:expr, $method:ident, $params:expr, $decode:ident) => {{
        let response = try_daemon_request(
            $cwd,
            |runtime_client| Ok(runtime_client.$method($params)),
            RuntimeClient::$decode,
        )?;
        response.map(serde_json::to_value).transpose()
    }};
}

fn daemon_list_has_rows(value: &serde_json::Value) -> bool {
    value.as_array().is_some_and(|rows| !rows.is_empty())
}

fn try_daemon_agents_list(
    cwd: &std::path::Path,
) -> Result<Option<Vec<tendi_core::agents::AgentRecord>>> {
    try_daemon_request(
        cwd,
        |runtime_client| {
            Ok(
                runtime_client
                    .agents_list(tendi_core::generated::runtime_contract::EmptyRequest {}),
            )
        },
        RuntimeClient::decode_agents_list_response,
    )?
    .map(|agents| {
        let value = serde_json::to_value(agents)?;
        Ok(serde_json::from_value(value)?)
    })
    .transpose()
}

fn try_daemon_skills_list(cwd: &std::path::Path) -> Result<Option<Vec<tendi_core::SkillRecord>>> {
    try_daemon_request(
        cwd,
        |runtime_client| {
            Ok(
                runtime_client
                    .skills_list(tendi_core::generated::runtime_contract::EmptyRequest {}),
            )
        },
        RuntimeClient::decode_skills_list_response,
    )?
    .map(|skills| {
        let value = serde_json::to_value(skills)?;
        Ok(serde_json::from_value(value)?)
    })
    .transpose()
}

fn try_daemon_sessions_snapshot(
    cwd: &std::path::Path,
) -> Result<Option<tendi_core::generated::runtime_contract::SessionSnapshot>> {
    try_daemon_request(
        cwd,
        |runtime_client| {
            Ok(runtime_client
                .sessions_snapshot(tendi_core::generated::runtime_contract::EmptyRequest {}))
        },
        RuntimeClient::decode_sessions_snapshot_response,
    )?
    .map(Ok)
    .transpose()
}

fn daemon_http_json(
    address: &str,
    method: &str,
    path: &str,
    body: Option<Vec<u8>>,
) -> Result<Option<serde_json::Value>> {
    let socket = match address.to_socket_addrs()?.next() {
        Some(socket) => socket,
        None => anyhow::bail!("daemon address has no socket: {address}"),
    };
    let mut stream = match TcpStream::connect_timeout(&socket, Duration::from_millis(150)) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::TimedOut
                    | std::io::ErrorKind::NotFound
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let token = env::var("TENDI_DAEMON_TOKEN").ok();
    let body = body.unwrap_or_default();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nAccept: application/json\r\nContent-Length: {}\r\n{}\r\n",
        body.len(),
        token
            .as_deref()
            .map(|value| format!("Authorization: Bearer {value}\r\n"))
            .unwrap_or_default(),
    )?;
    stream.write_all(&body)?;
    stream.flush()?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    let response = String::from_utf8(response)?;
    let (headers, body) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("daemon returned malformed HTTP response"))?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| anyhow::anyhow!("daemon returned malformed HTTP status"))?;
    if status == 401 {
        anyhow::bail!("daemon rejected the CLI token")
    }
    if !(200..300).contains(&status) {
        anyhow::bail!("daemon HTTP request failed with status {status}")
    }
    Ok(Some(serde_json::from_str(body)?))
}

fn invalidate_skills_projection(
    store: &tendi_core::storage::Store,
    cwd: &std::path::Path,
) -> Result<()> {
    store.invalidate_projection("skills", cwd)
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Reset { yes } => reset_database(yes),
        command => run_command(command),
    }
}

fn reset_database(yes: bool) -> Result<()> {
    let database = tendi_core::storage::default_db_path()?;
    let sessions = tendi_core::storage::session_database_path_for(&database)?;
    println!("Database files to remove:");
    println!("  {}", database.display());
    println!("  {}", sessions.display());
    if !yes && !confirm("Remove these databases and their SQLite journal files? [y/N] ")? {
        println!("aborted");
        return Ok(());
    }
    tendi_core::storage::reset_database_files(&database)?;
    println!("database reset complete");
    Ok(())
}

fn run_command(command: Command) -> Result<()> {
    let cwd = env::current_dir()?;
    maybe_offer_bundled_skill(&command)?;

    match command {
        Command::Reset { .. } => unreachable!("reset runs before database-aware startup hooks"),
        Command::Scan { json } => {
            if let Some(value) = try_daemon_json!(
                &cwd,
                scan,
                tendi_core::generated::runtime_contract::EmptyRequest {},
                decode_scan_response
            )? {
                let report = serde_json::from_value::<ScanReport<LegacyRuleScan>>(value)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    print_summary(&report)?;
                }
                return Ok(());
            }
            let store = tendi_core::storage::Store::open_default()?;
            let report = tendi_core::scan_and_persist_with_store(&cwd, &store)?.into_legacy();
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_summary(&report)?;
            }
        }
        Command::Agents { command } => match command {
            ListCommand::List { json } => {
                if let Some(agents) = try_daemon_agents_list(&cwd)? {
                    if !agents.is_empty() {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&agents)?);
                        } else {
                            print_agents(&agents)?;
                        }
                        return Ok(());
                    }
                }
                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "agents",
                    || store.list_agents_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "agents",
                            || tendi_core::agents::scan_agents(&cwd),
                            |report, revision| {
                                store.save_agents_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.agents)?);
                } else {
                    print_agents(&report.agents)?;
                }
            }
        },
        Command::Skills { command } => match command {
            SkillCommand::Guide { json } => {
                let markdown = tendi_core::bundled_skill::guide_markdown();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "name": "tendi",
                            "version": env!("CARGO_PKG_VERSION"),
                            "markdown": markdown,
                        }))?
                    );
                } else {
                    print!("{markdown}");
                }
            }
            SkillCommand::NormalizeGitSourceVersions => {
                let store = tendi_core::storage::Store::open_default()?;
                store.normalize_git_source_versions()?;
                println!("Git source revisions normalized and verified as full commit SHAs.");
            }
            SkillCommand::List { json } => {
                if let Some(skills) = try_daemon_skills_list(&cwd)? {
                    if !skills.is_empty() {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&skills)?);
                        } else {
                            println!("{}", tendi_core::skills::format_skill_table(&skills));
                        }
                        return Ok(());
                    }
                }
                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "skills",
                    || store.list_skills_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "skills",
                            || {
                                tendi_core::skills::scan_skills_for_project_roots_with_store(
                                    &cwd,
                                    &store,
                                    &[],
                                )
                            },
                            |report, revision| {
                                store.save_skills_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.skills)?);
                } else {
                    println!("{}", tendi_core::skills::format_skill_table(&report.skills));
                }
            }
            SkillCommand::Targets { json } => {
                let targets = tendi_core::skill_targets::listed_targets();
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&targets.collect::<Vec<_>>())?
                    );
                } else {
                    for target in targets {
                        let project_root = target.project_skills_root(&cwd)?;
                        let project_label = project_root
                            .strip_prefix(&cwd)
                            .unwrap_or(project_root.as_path())
                            .display()
                            .to_string();
                        println!(
                            "{:<20} {:<24} project={} global={}",
                            target.id,
                            target.display_name,
                            project_label,
                            if target.supports_global() {
                                "yes"
                            } else {
                                "no"
                            },
                        );
                    }
                }
            }
            SkillCommand::Sync { command } => match command {
                BackupCommand::Configure {
                    remote_url,
                    checkout,
                    json,
                } => {
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_configure,
                        tendi_core::generated::runtime_contract::SkillsBackupConfigureRequest {
                            repository: remote_url.clone(),
                            checkout_path: checkout
                                .as_ref()
                                .map(|path| path.to_string_lossy().into_owned()),
                            contents: None,
                        },
                        decode_skills_backup_configure_response
                    )? {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&value)?);
                        } else {
                            println!("Sync configured");
                        }
                        return Ok(());
                    }
                    let checkout_path =
                        checkout.unwrap_or(tendi_core::skill_backup::default_checkout_path()?);
                    let config =
                        tendi_core::skill_backup::BackupConfig::new(remote_url, checkout_path);
                    config.validate()?;
                    let working_directory = config
                        .checkout_path
                        .parent()
                        .unwrap_or_else(|| cwd.as_path());
                    tendi_core::skill_backup::validate_remote(
                        &config.remote_url,
                        working_directory,
                    )?;
                    let store = tendi_core::storage::Store::open_default()?;
                    let config = store.save_skill_backup_config(&config)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&config)?);
                    } else {
                        println!("Sync configured for {}", config.remote_url);
                    }
                }
                BackupCommand::Status { json } => {
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_status,
                        tendi_core::generated::runtime_contract::EmptyRequest {},
                        decode_skills_backup_status_response
                    )? {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    let config = store.skill_backup_config()?;
                    let versions = if config.is_some() {
                        tendi_core::skill_backup::backup_versions(&store, 1)?
                    } else {
                        Vec::new()
                    };
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(
                                &serde_json::json!({ "config": config, "versions": versions })
                            )?
                        );
                    } else if let Some(config) = config {
                        println!("remote: {}", config.remote_url);
                        println!("checkout: {}", config.checkout_path.display());
                        if let Some(version) = versions.first() {
                            println!("latest: {} {}", version.id, version.summary);
                        } else {
                            println!("latest: none");
                        }
                    } else {
                        println!("Sync is not configured");
                    }
                }
                BackupCommand::Run { json } => {
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_now,
                        tendi_core::generated::runtime_contract::EmptyRequest {},
                        decode_skills_backup_now_response
                    )? {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    refresh_backup_inventory(&store, &cwd)?;
                    let report = tendi_core::skill_backup::backup_now(&store, &cwd)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&report)?);
                    } else if let Some(commit) = report.commit {
                        println!(
                            "Synced {} skills and {} configuration sources ({commit})",
                            report.manifest.skills.len(),
                            report.manifest.artifacts.len()
                        );
                    } else {
                        println!("Sync is already current");
                    }
                }
                BackupCommand::Pull {
                    to,
                    scope,
                    dry_run,
                    yes,
                    conflict,
                    json,
                } => {
                    let request =
                        tendi_core::generated::runtime_contract::SkillsBackupPullRequest {
                            target: to.to_string(),
                            scope: runtime_scope(scope).to_string(),
                            dry_run: Some(true),
                            confirmed: None,
                            revision: None,
                            resolutions: None,
                        };
                    let daemon_plan = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_backup_pull(request.clone())),
                        RuntimeClient::decode_skills_backup_pull_response,
                    )?;
                    if let Some(preview) = daemon_plan {
                        if dry_run {
                            println!("{}", serde_json::to_string_pretty(&preview)?);
                            return Ok(());
                        }
                        let conflicts = preview
                            .operations
                            .iter()
                            .filter(|operation| operation.status == "conflict")
                            .collect::<Vec<_>>();
                        if !conflicts.is_empty() && conflict.is_none() {
                            anyhow::bail!(
                                "pull has local conflicts; pass --conflict skip, replace, or keep-both"
                            );
                        }
                        if json && !yes {
                            anyhow::bail!("--json requires --yes for a real pull");
                        }
                        if !yes && !confirm("Pull the published set onto this device? [y/N] ")? {
                            return Ok(());
                        }
                        let resolutions = conflict.map(|action| {
                            conflicts
                                .into_iter()
                                .map(|operation| {
                                    tendi_core::generated::runtime_contract::BackupRestoreResolution {
                                        id: operation.id.clone(),
                                        action: action.action().into(),
                                    }
                                })
                                .collect()
                        });
                        let apply =
                            tendi_core::generated::runtime_contract::SkillsBackupPullRequest {
                                dry_run: Some(false),
                                confirmed: Some(true),
                                revision: preview.revision,
                                resolutions,
                                ..request
                            };
                        let result = try_daemon_request(
                            &cwd,
                            |runtime_client| Ok(runtime_client.skills_backup_pull(apply)),
                            RuntimeClient::decode_skills_backup_pull_response,
                        )?
                        .context("daemon disappeared during pull")?;
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    } else {
                        let store = tendi_core::storage::Store::open_default()?;
                        let plan = tendi_core::skill_backup::plan_backup_pull(
                            &store, &cwd, &to, scope, None,
                        )?;
                        if dry_run {
                            println!("{}", serde_json::to_string_pretty(&plan)?);
                            return Ok(());
                        }
                        let conflicts = plan
                            .operations
                            .iter()
                            .filter(|operation| operation.status == "conflict")
                            .collect::<Vec<_>>();
                        if !conflicts.is_empty() && conflict.is_none() {
                            anyhow::bail!(
                                "pull has local conflicts; pass --conflict skip, replace, or keep-both"
                            );
                        }
                        if json && !yes {
                            anyhow::bail!("--json requires --yes for a real pull");
                        }
                        if !yes && !confirm("Pull the published set onto this device? [y/N] ")? {
                            return Ok(());
                        }
                        let resolutions = conflict
                            .map(|action| {
                                conflicts
                                    .into_iter()
                                    .map(|operation| {
                                        tendi_core::skill_backup::BackupRestoreResolution {
                                            id: operation.id.clone(),
                                            action: action.action().into(),
                                        }
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let result = tendi_core::skill_backup::apply_backup_pull(
                            &plan,
                            &store,
                            &cwd,
                            &resolutions,
                        )?;
                        println!("{}", serde_json::to_string_pretty(&result)?);
                    }
                }
                BackupCommand::Versions { limit, json } => {
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_versions,
                        tendi_core::generated::runtime_contract::SkillsBackupVersionsRequest {
                            limit: Some(limit as u64)
                        },
                        decode_skills_backup_versions_response
                    )? {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    let versions = tendi_core::skill_backup::backup_versions(&store, limit)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&versions)?);
                    } else {
                        for version in versions {
                            println!("{} {} {}", version.id, version.created_at, version.summary);
                        }
                    }
                }
                BackupCommand::Restore {
                    revision,
                    skills,
                    to,
                    scope,
                    dry_run,
                    yes,
                    conflict,
                    json,
                } => {
                    let daemon_restore_args =
                        tendi_core::generated::runtime_contract::SkillsBackupRestoreRequest {
                            revision: revision.clone(),
                            skill_ids: (!skills.is_empty()).then_some(skills.clone()),
                            target: to.to_string(),
                            scope: runtime_scope(scope).to_string(),
                            dry_run: Some(true),
                            confirmed: None,
                            resolutions: None,
                        };
                    if let Some(preview) = try_daemon_request(
                        &cwd,
                        |runtime_client| {
                            Ok(runtime_client.skills_backup_restore(daemon_restore_args.clone()))
                        },
                        RuntimeClient::decode_skills_backup_restore_response,
                    )? {
                        let has_conflicts = preview
                            .operations
                            .iter()
                            .any(|operation| operation.status == "conflict");
                        let has_planned = preview
                            .operations
                            .iter()
                            .any(|operation| operation.status == "planned");
                        if dry_run {
                            println!("{}", serde_json::to_string_pretty(&preview)?);
                            return Ok(());
                        }
                        if json && !yes {
                            anyhow::bail!("--json requires --yes for a real restore");
                        }
                        if has_conflicts && conflict.is_none() {
                            anyhow::bail!(
                                "restore has conflicts; pass --conflict skip, --conflict replace, or --conflict keep-both"
                            );
                        }
                        if !has_planned && !has_conflicts {
                            return Ok(());
                        }
                        if !yes && !confirm("Restore these sync skills? [y/N] ")? {
                            println!("aborted");
                            return Ok(());
                        }
                        let resolutions = conflict.map(|action| preview.operations.iter()
                            .filter(|operation| operation.status == "conflict")
                            .map(|operation| tendi_core::generated::runtime_contract::BackupRestoreResolution {
                                id: operation.id.clone(),
                                action: action.action().to_string(),
                            })
                            .collect::<Vec<_>>());
                        let apply_args =
                            tendi_core::generated::runtime_contract::SkillsBackupRestoreRequest {
                                dry_run: Some(false),
                                confirmed: Some(true),
                                resolutions,
                                ..daemon_restore_args
                            };
                        let applied = try_daemon_request(
                            &cwd,
                            |runtime_client| Ok(runtime_client.skills_backup_restore(apply_args)),
                            RuntimeClient::decode_skills_backup_restore_response,
                        )?
                        .ok_or_else(|| anyhow::anyhow!("daemon disappeared during restore"))?;
                        println!("{}", serde_json::to_string_pretty(&applied)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    let plan = tendi_core::skill_backup::plan_backup_restore(
                        &store, &cwd, &revision, &skills, &to, scope,
                    )?;
                    if dry_run {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&plan)?);
                        } else {
                            print_backup_restore_operations(&plan)?;
                        }
                        return Ok(());
                    }
                    if json && !yes {
                        anyhow::bail!("--json requires --yes for a real restore");
                    }
                    if !json {
                        print_backup_restore_operations(&plan)?;
                    }
                    let has_conflicts = plan
                        .operations
                        .iter()
                        .any(|operation| operation.status == "conflict");
                    let has_planned = plan
                        .operations
                        .iter()
                        .any(|operation| operation.status == "planned");
                    if has_conflicts && conflict.is_none() {
                        anyhow::bail!(
                            "restore has conflicts; pass --conflict skip, --conflict replace, or --conflict keep-both"
                        );
                    }
                    if !has_planned && !has_conflicts {
                        return Ok(());
                    }
                    if !yes && !confirm("Restore these sync skills? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    let resolutions = conflict
                        .map(|conflict| {
                            plan.operations
                                .iter()
                                .filter(|operation| operation.status == "conflict")
                                .map(|operation| {
                                    tendi_core::skill_backup::BackupRestoreResolution {
                                        id: operation.id.clone(),
                                        action: conflict.action().to_string(),
                                    }
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    let applied = tendi_core::skill_backup::apply_backup_restore_without_database(
                        &plan,
                        &resolutions,
                    )?;
                    let operations = applied.operations;
                    let snapshots =
                        tendi_core::skills::capture_skill_snapshots(&applied.source_records)?;
                    store.persist_skill_update_persistence_for_workspace(
                        &cwd,
                        &applied.source_records,
                        &snapshots,
                    )?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&operations)?);
                    } else {
                        for operation in operations {
                            println!(
                                "{} {} -> {}",
                                operation.status,
                                operation.name,
                                operation.target.display()
                            );
                        }
                    }
                }
                BackupCommand::Add { path, name, json } => {
                    let name = name
                        .or_else(|| {
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .map(str::to_string)
                        })
                        .ok_or_else(|| {
                            anyhow::anyhow!("--name is required when the path has no file name")
                        })?;
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_adopt,
                        tendi_core::generated::runtime_contract::SkillsBackupAdoptRequest {
                            name: name.clone(),
                            skill_path: path.to_string_lossy().into_owned(),
                        },
                        decode_skills_backup_adopt_response
                    )? {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    let record =
                        tendi_core::skill_backup::skill_backup_record_for_adoption(&path, name)?;
                    store.persist_skill_update_persistence_for_workspace(
                        &cwd,
                        std::slice::from_ref(&record),
                        &[],
                    )?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&record)?);
                    } else {
                        println!("Added {} to sync", record.skill_name);
                    }
                }
                BackupCommand::Disconnect { yes } => {
                    if !yes && !confirm("Disconnect this machine from skill sync? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    if let Some(value) = try_daemon_json!(
                        &cwd,
                        skills_backup_disconnect,
                        tendi_core::generated::runtime_contract::EmptyRequest {},
                        decode_skills_backup_disconnect_response
                    )? {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                        return Ok(());
                    }
                    let store = tendi_core::storage::Store::open_default()?;
                    if store.clear_skill_backup_config()? {
                        println!("Disconnected this machine from skill sync");
                    } else {
                        println!("Sync was not configured");
                    }
                }
            },
            SkillCommand::Add {
                source,
                to,
                scope,
                skills,
                list,
                copy,
                overwrite,
                visibility,
                dry_run,
                yes,
                json,
            } => {
                if list {
                    let plan = tendi_core::skills::list_installable_skills(&cwd, &source)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&plan)?);
                    } else {
                        print_installable_skills(&plan)?;
                    }
                    return Ok(());
                }

                let daemon_add_args = tendi_core::generated::runtime_contract::SkillsAddRequest {
                    source: source.clone(),
                    target: to.to_string(),
                    scope: runtime_scope(scope).to_string(),
                    skills: skills.clone(),
                    copy,
                    overwrite,
                    visibility: runtime_visibility(visibility),
                    dry_run: true,
                    preview_id: None,
                };
                if let Some(preview) = try_daemon_request(
                    &cwd,
                    |runtime_client| Ok(runtime_client.skills_add(daemon_add_args.clone())),
                    RuntimeClient::decode_skills_add_response,
                )? {
                    if dry_run {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                        return Ok(());
                    }
                    if json && !yes {
                        anyhow::bail!("--json requires --yes for a real installation");
                    }
                    if !yes && !confirm("Install these skills? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    let preview_id = preview.preview_id.as_deref().ok_or_else(|| {
                        anyhow::anyhow!("daemon skill add preview has no preview id")
                    })?;
                    let apply_args = tendi_core::generated::runtime_contract::SkillsAddRequest {
                        dry_run: false,
                        preview_id: Some(preview_id.to_string()),
                        ..daemon_add_args
                    };
                    let applied = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_add(apply_args)),
                        RuntimeClient::decode_skills_add_response,
                    )?
                    .ok_or_else(|| {
                        anyhow::anyhow!("daemon disappeared during skill installation")
                    })?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&applied)?);
                    } else {
                        println!("{}", serde_json::to_string_pretty(&applied)?);
                    }
                    return Ok(());
                }

                let options = tendi_core::skills::SkillAddOptions {
                    source,
                    target: to,
                    scope,
                    skills,
                    copy,
                    overwrite,
                    visibility: visibility.into(),
                };
                let plan = tendi_core::skills::plan_skill_add(&cwd, &options)?;
                if dry_run {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&plan)?);
                    } else {
                        print_skill_add_plan(&plan)?;
                    }
                    return Ok(());
                }
                if json && !yes {
                    anyhow::bail!("--json requires --yes for a real installation");
                }
                let source_fingerprint = tendi_core::skills::skill_add_catalog_fingerprint(&plan)?;
                if !yes && !confirm("Install these skills? [y/N] ")? {
                    println!("aborted");
                    return Ok(());
                }
                let resources = tendi_core::coordination::acquire_file_resources(
                    &tendi_core::skills::skill_add_resource_paths(&plan)?,
                )?;
                if tendi_core::skills::skill_add_catalog_fingerprint(&plan)? != source_fingerprint {
                    anyhow::bail!(
                        "skill source changed since preview; preview the installation again"
                    );
                }
                let report = tendi_core::skills::apply_skill_add_preview(&plan, &options)?;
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
                let source_records = tendi_core::skills::skill_source_records_for_add(&report)?;
                let snapshots = tendi_core::skills::capture_skill_snapshots(&source_records)?;
                let store = tendi_core::storage::Store::open_default()?;
                store.upsert_skill_visibilities_for_workspace(&cwd, &visibility_values)?;
                store.persist_skill_update_persistence_for_workspace(
                    &cwd,
                    &source_records,
                    &snapshots,
                )?;
                drop(resources);
                if json {
                    let scan = refresh_projection(&store, &cwd, "skills",
                        || tendi_core::skills::scan_skills_for_project_roots_with_store(&cwd, &store, &[]),
                        |report, revision| store.save_skills_for_workspace_if_revision(&cwd, report, revision))
                        .context("skills were installed successfully; their projection refresh is still pending")?;
                    println!(
                        "{}",
                        serde_json::json!({
                            "applied": true,
                            "report": report,
                            "skills": scan.skills,
                        })
                    );
                } else {
                    print_skill_add_results(&report.results)?;
                }
            }
            SkillCommand::Restore { dry_run, yes } => {
                let store = tendi_core::storage::Store::open_default()?;
                let plan = tendi_core::skill_restore::plan_project_skill_restore(&cwd, &store)?;
                print_skill_restore_operations(
                    &plan.lock_path,
                    &plan.target_root,
                    &plan.operations,
                )?;
                if dry_run || !plan.operations.iter().any(|item| item.status == "planned") {
                    return Ok(());
                }
                if !yes && !confirm("Restore these project skills? [y/N] ")? {
                    println!("aborted");
                    return Ok(());
                }
                let applied =
                    tendi_core::skill_restore::apply_project_skill_restore_without_database(&plan)?;
                let report = applied.report;
                let snapshots =
                    tendi_core::skills::capture_skill_snapshots(&applied.source_records)?;
                store.persist_skill_update_persistence_for_workspace(
                    &cwd,
                    &applied.source_records,
                    &snapshots,
                )?;
                print_skill_restore_operations(
                    &report.lock_path,
                    &report.target_root,
                    &report.operations,
                )?;
            }
            SkillCommand::Set {
                pattern,
                visibility,
                dry_run,
                yes,
            } => {
                let daemon_args = tendi_core::generated::runtime_contract::SkillsSetRequest {
                    skill_ids: None,
                    pattern: Some(pattern.clone()),
                    visibility: runtime_visibility(visibility),
                    dry_run: Some(true),
                };
                if let Some(preview) = try_daemon_request(
                    &cwd,
                    |runtime_client| Ok(runtime_client.skills_set(daemon_args.clone())),
                    RuntimeClient::decode_skills_set_response,
                )? {
                    if dry_run {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                        return Ok(());
                    }
                    if !yes && !confirm("Apply this visibility change? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    let apply_args = tendi_core::generated::runtime_contract::SkillsSetRequest {
                        dry_run: Some(false),
                        ..daemon_args
                    };
                    let applied = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_set(apply_args)),
                        RuntimeClient::decode_skills_set_response,
                    )?
                    .ok_or_else(|| {
                        anyhow::anyhow!("daemon disappeared during visibility update")
                    })?;
                    println!("{}", serde_json::to_string_pretty(&applied)?);
                    return Ok(());
                }
                let scan = tendi_core::skills::scan_skills(&cwd)?;
                let ids = tendi_core::skills::skill_ids_matching_pattern(&scan, &pattern);
                let visibility = visibility.into();
                let skill_paths = scan
                    .skills
                    .iter()
                    .filter(|skill| {
                        ids.iter()
                            .any(|id| tendi_core::skills::skill_matches_id(skill, id))
                    })
                    .flat_map(|skill| skill.paths.iter())
                    .map(|path| path.path.clone())
                    .collect::<Vec<_>>();
                let changeset = tendi_core::skills::plan_visibility(&cwd, &pattern, visibility)?;
                if run_changeset(changeset, dry_run, yes, &cwd, &skill_paths)? {
                    let visibility_values = skill_paths
                        .iter()
                        .map(|path| {
                            (
                                path.canonicalize().unwrap_or_else(|_| path.clone()),
                                visibility,
                            )
                        })
                        .collect::<Vec<_>>();
                    let store = tendi_core::storage::Store::open_default()?;
                    store.upsert_skill_visibilities_for_workspace(&cwd, &visibility_values)?;
                }
            }
            SkillCommand::Wrap {
                name,
                pattern,
                manual_children,
                refresh,
                dry_run,
                yes,
            } => {
                let daemon_args = tendi_core::generated::runtime_contract::SkillsWrapRequest {
                    name: name.clone(),
                    skill_ids: None,
                    pattern: Some(pattern.clone()),
                    description: None,
                    manual_children: Some(manual_children),
                    refresh: Some(refresh),
                    dry_run: Some(true),
                };
                if let Some(preview) = try_daemon_request(
                    &cwd,
                    |runtime_client| Ok(runtime_client.skills_wrap(daemon_args.clone())),
                    RuntimeClient::decode_skills_wrap_response,
                )? {
                    if dry_run {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                        return Ok(());
                    }
                    if !yes && !confirm("Apply this wrapper change? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    let apply_args = tendi_core::generated::runtime_contract::SkillsWrapRequest {
                        dry_run: Some(false),
                        ..daemon_args
                    };
                    let applied = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_wrap(apply_args)),
                        RuntimeClient::decode_skills_wrap_response,
                    )?
                    .ok_or_else(|| anyhow::anyhow!("daemon disappeared during wrapper update"))?;
                    println!("{}", serde_json::to_string_pretty(&applied)?);
                    return Ok(());
                }
                let changeset = if refresh {
                    tendi_core::skills::refresh_wrapper(&cwd, &name, &pattern, manual_children)?
                } else {
                    tendi_core::skills::plan_wrapper(&cwd, &name, &pattern, manual_children)?
                };
                let skill_paths = if manual_children {
                    let scan = tendi_core::skills::scan_skills(&cwd)?;
                    let ids = tendi_core::skills::skill_ids_matching_pattern(&scan, &pattern);
                    scan.skills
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
                run_changeset(changeset, dry_run, yes, &cwd, &skill_paths)?;
            }
            SkillCommand::Updates { json, check } => {
                if check {
                    let updates = tendi_core::skills::check_skill_updates(&cwd)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&updates)?);
                    } else {
                        print_checked_updates(&updates)?;
                    }
                    return Ok(());
                }

                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "skills",
                    || store.list_skills_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "skills",
                            || {
                                tendi_core::skills::scan_skills_for_project_roots_with_store(
                                    &cwd,
                                    &store,
                                    &[],
                                )
                            },
                            |report, revision| {
                                store.save_skills_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.skills)?);
                } else {
                    print_skill_updates(&report.skills)?;
                }
            }
            SkillCommand::Update {
                pattern,
                dry_run,
                yes,
            } => {
                let daemon_args = tendi_core::generated::runtime_contract::SkillsUpdateRequest {
                    skill_ids: None,
                    pattern: Some(pattern.clone()),
                    resolutions: None,
                    dry_run: Some(true),
                };
                if let Some(preview) = try_daemon_request(
                    &cwd,
                    |runtime_client| Ok(runtime_client.skills_update(daemon_args.clone())),
                    RuntimeClient::decode_skills_update_response,
                )? {
                    if dry_run {
                        println!("{}", serde_json::to_string_pretty(&preview)?);
                        return Ok(());
                    }
                    if !yes && !confirm("Apply these updates? [y/N] ")? {
                        println!("aborted");
                        return Ok(());
                    }
                    let apply_args = tendi_core::generated::runtime_contract::SkillsUpdateRequest {
                        dry_run: Some(false),
                        ..daemon_args
                    };
                    let applied = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_update(apply_args)),
                        RuntimeClient::decode_skills_update_response,
                    )?
                    .ok_or_else(|| anyhow::anyhow!("daemon disappeared during skill update"))?;
                    println!("{}", serde_json::to_string_pretty(&applied)?);
                    return Ok(());
                }
                let plan = tendi_core::skills::plan_skill_updates(&cwd, &pattern)?;
                print_update_plan(&plan)?;
                if dry_run {
                    return Ok(());
                }
                if !plan.can_apply() {
                    println!("No applicable updates.");
                    return Ok(());
                }
                if !yes && !confirm("Apply these updates? [y/N] ")? {
                    println!("aborted");
                    return Ok(());
                }
                let store = tendi_core::storage::Store::open_default()?;
                let prepared = tendi_core::skills::prepare_skill_update_plan_with_resolutions(
                    &plan,
                    &std::collections::BTreeMap::new(),
                )?;
                tendi_core::skills::apply_prepared_skill_update_plan_for_workspace(
                    &store, &cwd, &prepared,
                )?;
                println!("applied");
            }
            SkillCommand::Link {
                source,
                to,
                scope,
                name,
                dry_run,
                yes,
            } => {
                // skills_distribute is the active contract.  The deprecated
                // link method supports a custom destination name that the
                // distribution contract does not expose, so keep that
                // narrow case on the core implementation below.
                if name.is_none() {
                    let daemon_args =
                        tendi_core::generated::runtime_contract::SkillsDistributeRequest {
                            source_paths: vec![source.clone()],
                            target: Some(to.to_string()),
                            targets: None,
                            scope: runtime_scope(scope).to_string(),
                            mode: "symlink".to_string(),
                            dry_run: Some(true),
                            preview_id: None,
                        };
                    if let Some(preview) = try_daemon_request(
                        &cwd,
                        |runtime_client| Ok(runtime_client.skills_distribute(daemon_args.clone())),
                        RuntimeClient::decode_skills_distribute_response,
                    )? {
                        if dry_run {
                            println!("{}", serde_json::to_string_pretty(&preview)?);
                            return Ok(());
                        }
                        if !yes && !confirm("Apply this link? [y/N] ")? {
                            println!("aborted");
                            return Ok(());
                        }
                        let preview_id = preview.preview_id.clone().ok_or_else(|| {
                            anyhow::anyhow!("daemon returned no skill distribution preview")
                        })?;
                        let applied_args =
                            tendi_core::generated::runtime_contract::SkillsDistributeRequest {
                                dry_run: Some(false),
                                preview_id: Some(preview_id),
                                ..daemon_args
                            };
                        let applied = try_daemon_request(
                            &cwd,
                            |runtime_client| Ok(runtime_client.skills_distribute(applied_args)),
                            RuntimeClient::decode_skills_distribute_response,
                        )?
                        .ok_or_else(|| anyhow::anyhow!("daemon disappeared during skill link"))?;
                        println!("{}", serde_json::to_string_pretty(&applied)?);
                        return Ok(());
                    }
                }
                let source = std::path::PathBuf::from(source);
                let preview = tendi_core::skills::materialize_skill_dir_for_target(
                    &source,
                    &to,
                    scope,
                    &cwd,
                    name.as_deref(),
                    false,
                    false,
                    true,
                )?;
                println!(
                    "{} {} -> {}",
                    preview.mode,
                    preview.source.display(),
                    preview.target.display()
                );
                if dry_run {
                    return Ok(());
                }
                if !yes && !confirm("Apply this link? [y/N] ")? {
                    println!("aborted");
                    return Ok(());
                }
                let store = tendi_core::storage::Store::open_default()?;
                let _resources = tendi_core::coordination::ResourceReservation::acquire(&[
                    tendi_core::coordination::ResourceRequest::named(
                        store.path(),
                        tendi_core::coordination::shared_projection_key("skills"),
                    ),
                    tendi_core::coordination::ResourceRequest::files(vec![
                        source.clone(),
                        preview.target.clone(),
                    ])?,
                ])?;
                let result = tendi_core::skills::materialize_skill_dir_for_target(
                    &source,
                    &to,
                    scope,
                    &cwd,
                    name.as_deref(),
                    false,
                    false,
                    false,
                )?;
                store.copy_skill_visibility_for_workspace(
                    &cwd,
                    &result.source,
                    &result.target,
                    false,
                )?;
                invalidate_skills_projection(&store, &cwd)?;
                println!("{}: {}", result.mode, result.health);
            }
        },
        Command::Setup { command } => match command {
            SetupCommand::Skills {
                to,
                overwrite,
                dry_run,
                yes,
                json,
            } => {
                let agent = to.into();
                if !dry_run {
                    if let Some(value) = try_daemon_request(
                        &cwd,
                        |runtime_client| {
                            Ok(runtime_client.bundled_skill_install(
                            tendi_core::generated::runtime_contract::BundledSkillInstallRequest {
                                agent: Some(runtime_agent_kind(agent)),
                                overwrite: Some(overwrite),
                            },
                        ))
                        },
                        RuntimeClient::decode_bundled_skill_install_response,
                    )? {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&value)?);
                        } else if value.applied {
                            println!("installed");
                        } else {
                            println!("up to date");
                        }
                        return Ok(());
                    }
                }
                let plan = tendi_core::bundled_skill::plan_install(agent)?;
                if dry_run {
                    if json {
                        println!("{}", serde_json::to_string_pretty(&plan)?);
                    } else {
                        print_bundled_skill_install_plan(&plan)?;
                    }
                    return Ok(());
                }
                if json && !yes {
                    anyhow::bail!("--json requires --yes for a real installation");
                }
                if plan.requires_overwrite && !overwrite {
                    if !json {
                        print_bundled_skill_install_plan(&plan)?;
                    }
                    anyhow::bail!(
                        "the target contains different content; inspect it and rerun with --overwrite"
                    );
                }
                if !yes && !plan.changes.changes.is_empty() {
                    print_bundled_skill_install_plan(&plan)?;
                    let question = if plan.requires_overwrite {
                        "Replace the existing bundled skill files? [y/N] "
                    } else {
                        "Install the Tendi skill? [Y/n] "
                    };
                    let confirmed = if plan.requires_overwrite {
                        confirm(question)?
                    } else {
                        confirm_default_yes(question)?
                    };
                    if !confirmed {
                        tendi_core::bundled_skill::dismiss_prompt()?;
                        println!("aborted");
                        return Ok(());
                    }
                }
                let report = tendi_core::bundled_skill::install(agent, overwrite, false)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else if report.applied {
                    println!("installed: {}", report.status.target.display());
                } else {
                    println!("up to date: {}", report.status.target.display());
                }
            }
        },
        Command::Sessions { command } => match command {
            SessionCommand::Current { agent, json } => {
                let session = tendi_core::sessions::current_session(&cwd, agent.map(Into::into))?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&session)?);
                } else {
                    println!("agent: {}\nid: {}", session.agent.label(), session.id);
                    println!(
                        "path: {}",
                        session
                            .path
                            .as_ref()
                            .map(|path| path.display().to_string())
                            .unwrap_or_else(|| "unavailable".to_string())
                    );
                }
            }
            SessionCommand::List { json } => {
                if let Some(snapshot) = try_daemon_sessions_snapshot(&cwd)? {
                    let scope_key = workspace_scope_key(&cwd)?;
                    if snapshot.scope_key != scope_key.as_str() {
                        anyhow::bail!("daemon returned a snapshot for another workspace");
                    }
                    let sessions = serde_json::from_value::<Vec<tendi_core::SessionRecord>>(
                        serde_json::to_value(snapshot.payload)?,
                    )?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&sessions)?);
                    } else {
                        print_sessions(&sessions)?;
                    }
                    return Ok(());
                }
                let store = tendi_core::storage::Store::open_default()?;
                let scope_key = workspace_scope_key(&cwd)?;
                if json {
                    if let Some(payload) =
                        store.normalized_snapshot_json_for_scope(&scope_key, "sessions")?
                    {
                        println!("{payload}");
                        return Ok(());
                    }
                }
                let mut report = store.list_sessions_for_scope(&scope_key)?;
                if report.sessions.is_empty()
                    && store.sessions_last_scan_at_for_scope(&scope_key)?.is_none()
                {
                    let settings = store.app_settings()?;
                    let additional_session_roots = settings
                        .additional_session_roots
                        .into_iter()
                        .map(std::path::PathBuf::from)
                        .collect::<Vec<_>>();
                    let cache = store.session_scan_cache_for_scope(&scope_key)?;
                    let tendi_core::sessions::SessionScan { sessions, warnings } =
                        tendi_core::sessions::scan_sessions_with_additional_roots_cached(
                            &cwd,
                            &additional_session_roots,
                            &cache,
                        )?;
                    let mut sessions = sessions;
                    store.resolve_session_projects_for_scope(&scope_key, &mut sessions)?;
                    store.save_sessions_at_for_scope(
                        &scope_key,
                        &tendi_core::sessions::SessionScan {
                            sessions: sessions.clone(),
                            warnings: warnings.clone(),
                        },
                        unix_now(),
                    )?;
                    report = tendi_core::sessions::SessionScan { sessions, warnings };
                } else {
                    store.resolve_session_projects_for_scope(&scope_key, &mut report.sessions)?;
                }
                if json {
                    if let Some(payload) =
                        store.normalized_snapshot_json_for_scope(&scope_key, "sessions")?
                    {
                        println!("{payload}");
                    } else {
                        let stdout = std::io::stdout();
                        let mut output = stdout.lock();
                        serde_json::to_writer_pretty(&mut output, &report.sessions)?;
                        writeln!(output)?;
                    }
                } else {
                    print_sessions(&report.sessions)?;
                }
            }
            SessionCommand::Search {
                query,
                json,
                options,
            } => {
                session_cli::search(&cwd, query, options, json)?;
            }
            SessionCommand::Refresh { json } => {
                let report = session_cli::refresh(&cwd)?;
                if json {
                    println!("{}", serde_json::to_string(&report)?);
                }
            }
            SessionCommand::Transcript {
                path,
                current,
                agent,
                json,
                options,
            } => {
                session_cli::transcript(&cwd, path, current, agent, options, json)?;
            }
        },
        Command::Rules { command } => match command {
            ListCommand::List { json } => {
                if let Some(value) = try_daemon_json!(
                    &cwd,
                    rules_list,
                    tendi_core::generated::runtime_contract::EmptyRequest {},
                    decode_rules_list_response
                )? {
                    if daemon_list_has_rows(&value) {
                        let report = LegacyRuleScan {
                            rules: serde_json::from_value(value)?,
                            warnings: Vec::new(),
                        };
                        if json {
                            println!("{}", serde_json::to_string_pretty(&report)?);
                        } else {
                            print_rules(&report.rules)?;
                        }
                        return Ok(());
                    }
                }
                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "rules",
                    || store.list_rules_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "rules",
                            || tendi_core::rules::scan_rules(&cwd),
                            |report, revision| {
                                store.save_rules_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?
                .into_legacy();
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.rules)?);
                } else {
                    print_rules(&report.rules)?;
                }
            }
        },
        Command::Hooks { command } => match command {
            ListCommand::List { json } => {
                if let Some(value) = try_daemon_json!(
                    &cwd,
                    hooks_list,
                    tendi_core::generated::runtime_contract::EmptyRequest {},
                    decode_hooks_list_response
                )? {
                    if daemon_list_has_rows(&value) {
                        let report = tendi_core::HookScan {
                            hooks: serde_json::from_value(value)?,
                            warnings: Vec::new(),
                        };
                        if json {
                            println!("{}", serde_json::to_string_pretty(&report)?);
                        } else {
                            print_hooks(&report.hooks)?;
                        }
                        return Ok(());
                    }
                }
                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "hooks",
                    || store.list_hooks_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "hooks",
                            || tendi_core::hooks::scan_hooks(&cwd),
                            |report, revision| {
                                store.save_hooks_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.hooks)?);
                } else {
                    print_hooks(&report.hooks)?;
                }
            }
        },
        Command::Mcp { command } => match command {
            ListCommand::List { json } => {
                if let Some(value) = try_daemon_json!(
                    &cwd,
                    mcp_list,
                    tendi_core::generated::runtime_contract::EmptyRequest {},
                    decode_mcp_list_response
                )? {
                    if daemon_list_has_rows(&value) {
                        let report = tendi_core::McpScan {
                            servers: serde_json::from_value(value)?,
                            warnings: Vec::new(),
                        };
                        if json {
                            println!("{}", serde_json::to_string_pretty(&report)?);
                        } else {
                            print_mcp(&report.servers)?;
                        }
                        return Ok(());
                    }
                }
                let store = tendi_core::storage::Store::open_default()?;
                let report = ensure_projection(
                    &store,
                    "mcp",
                    || store.list_mcp_for_workspace(&cwd),
                    || {
                        refresh_projection(
                            &store,
                            &cwd,
                            "mcp",
                            || tendi_core::mcp::scan_mcp(&cwd),
                            |report, revision| {
                                store.save_mcp_for_workspace_if_revision(&cwd, report, revision)
                            },
                        )
                    },
                )?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&report.servers)?);
                } else {
                    print_mcp(&report.servers)?;
                }
            }
        },
        Command::Assistant { command } => match command {
            AssistantCommand::Ask { json } => {
                let mut input = String::new();
                std::io::stdin().read_to_string(&mut input)?;
                let request: tendi_core::assistant::AssistantAskRequest =
                    serde_json::from_str(&input)
                        .context("assistant ask input must be a JSON object")?;
                let response = tendi_core::assistant::ask(request);
                if json {
                    println!("{}", serde_json::to_string(&response)?);
                } else if response.status == "completed" {
                    println!("{}", response.answer);
                } else {
                    anyhow::bail!(
                        response
                            .error
                            .unwrap_or_else(|| "assistant request failed".to_string())
                    );
                }
            }
        },
    }

    Ok(())
}

fn print_agents(agents: &[tendi_core::AgentRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<10} {:<10} {:<24} {}",
        "agent", "installed", "version", "config"
    )?;
    for agent in agents {
        writeln!(
            stdout,
            "{:<10} {:<10} {:<24} {}",
            agent_label(agent.kind),
            agent.installed,
            agent.version.as_deref().unwrap_or("-"),
            agent
                .config_dir
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "-".to_string())
        )?;
    }
    Ok(())
}

fn print_update_plan(plan: &tendi_core::skills::SkillUpdatePlan) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    for change in &plan.file_changes.changes {
        let op = if change.before.is_some() { "M" } else { "A" };
        writeln!(stdout, "{op} {}", change.path.display())?;
    }
    for action in &plan.git_updates {
        writeln!(
            stdout,
            "G {} {} -> {}",
            action.name,
            action.current_version.as_deref().unwrap_or("-"),
            action
                .latest_version
                .as_deref()
                .map(short_hash)
                .unwrap_or_else(|| "-".to_string())
        )?;
    }
    for update in &plan.directory_updates {
        for file in &update.files {
            let op = if matches!(file.status.as_str(), "conflict" | "unavailable" | "binary") {
                "!"
            } else if !file.after_exists {
                "D"
            } else if file.before_exists {
                "M"
            } else {
                "A"
            };
            writeln!(
                stdout,
                "{op} {} ({})",
                update.target.join(&file.path).display(),
                file.status
            )?;
        }
    }
    for skipped in &plan.skipped {
        writeln!(stdout, "S {} {}", skipped.name, skipped.status)?;
    }
    Ok(())
}

fn print_installable_skills(plan: &tendi_core::skills::SkillAddPlan) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "source: {} ({})", plan.source, plan.source_kind)?;
    writeln!(stdout, "{:<28} {:<34} description", "name", "path")?;
    for skill in &plan.available {
        writeln!(
            stdout,
            "{:<28} {:<34} {}",
            skill.name,
            compact_cli(&skill.relative_path, 34),
            skill.description.as_deref().unwrap_or("-")
        )?;
    }
    Ok(())
}

fn print_skill_add_plan(plan: &tendi_core::skills::SkillAddPlan) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "source: {} ({})", plan.source, plan.source_kind)?;
    for operation in &plan.operations {
        writeln!(
            stdout,
            "A {} {} -> {} ({})",
            operation.name,
            operation.source.display(),
            operation.target.display(),
            operation.mode
        )?;
    }
    Ok(())
}

fn print_skill_restore_operations(
    lock_path: &std::path::Path,
    target_root: &std::path::Path,
    operations: &[tendi_core::skill_restore::SkillRestoreOperation],
) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "lock: {}", lock_path.display())?;
    writeln!(stdout, "target: {}", target_root.display())?;
    for operation in operations {
        writeln!(
            stdout,
            "{} {} -> {}{}",
            operation.status,
            operation.name,
            operation.target.display(),
            operation
                .message
                .as_deref()
                .map(|message| format!(" ({message})"))
                .unwrap_or_default()
        )?;
    }
    Ok(())
}

fn print_backup_restore_operations(
    plan: &tendi_core::skill_backup::BackupRestorePlan,
) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "sync version: {}", plan.revision)?;
    writeln!(stdout, "target: {}", plan.target_root.display())?;
    for operation in &plan.operations {
        writeln!(
            stdout,
            "{} {} -> {}{}",
            operation.status,
            operation.name,
            operation.target.display(),
            operation
                .message
                .as_deref()
                .map(|message| format!(" ({message})"))
                .unwrap_or_default(),
        )?;
    }
    Ok(())
}

fn print_skill_add_results(results: &[tendi_core::skills::MaterializeResult]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    for result in results {
        writeln!(
            stdout,
            "{}: {} -> {} ({})",
            result.mode,
            result.source.display(),
            result.target.display(),
            result.health
        )?;
    }
    Ok(())
}

fn print_checked_updates(updates: &[tendi_core::skills::SkillUpdateReport]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<28} {:<18} {:<12} {:<12} {}",
        "name", "status", "current", "latest", "source"
    )?;
    for update in updates {
        writeln!(
            stdout,
            "{:<28} {:<18} {:<12} {:<12} {}",
            update.name,
            update.status,
            update.current_version.as_deref().unwrap_or("-"),
            update
                .latest_version
                .as_deref()
                .map(short_hash)
                .unwrap_or_else(|| "-".to_string()),
            update.source.as_deref().unwrap_or("-")
        )?;
    }
    Ok(())
}

fn print_skill_updates(skills: &[tendi_core::SkillRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<28} {:<12} {:<18} {}",
        "name", "status", "version", "source"
    )?;
    for skill in skills {
        let version = skill
            .paths
            .iter()
            .find_map(|path| path.source_version.as_deref())
            .unwrap_or("-");
        writeln!(
            stdout,
            "{:<28} {:<12} {:<18} {}",
            skill.name, skill.update_status, version, skill.source_summary
        )?;
    }
    Ok(())
}

fn short_hash(value: &str) -> String {
    value.chars().take(12).collect()
}

fn compact_cli(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let keep = max.saturating_sub(3);
    format!("{}...", value.chars().take(keep).collect::<String>())
}

fn print_sessions(sessions: &[tendi_core::SessionRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<8} {:<36} {:<6} {:<28} {:<28} {}",
        "agent", "id", "msgs", "started", "updated", "title"
    )?;
    for session in sessions.iter().take(80) {
        writeln!(
            stdout,
            "{:<8} {:<36} {:<6} {:<28} {:<28} {}",
            agent_label(session.agent),
            session.id,
            session
                .message_count
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            session.started_at.as_deref().unwrap_or("-"),
            session.updated_at.as_deref().unwrap_or("-"),
            session.title.as_deref().unwrap_or("-")
        )?;
    }
    Ok(())
}

fn print_transcript(items: &[tendi_core::TranscriptItem]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{:<9} {:<8} {:<16} body", "kind", "time", "tag")?;
    for item in items {
        writeln!(
            stdout,
            "{:<9} {:<8} {:<16} {}",
            item.kind,
            item.time
                .as_deref()
                .map(tendi_core::transcript::compact_local_time)
                .as_deref()
                .unwrap_or("-"),
            item.tag.as_deref().unwrap_or("-"),
            item.body.replace('\n', " ")
        )?;
    }
    Ok(())
}

fn print_rules(rules: &[LegacyRuleRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<16} {:<12} {:<8} {:<5} {}",
        "agents", "kind", "scope", "order", "path"
    )?;
    for rule in rules {
        let agents = rule
            .agents
            .iter()
            .copied()
            .map(agent_label)
            .collect::<Vec<_>>()
            .join(",");
        writeln!(
            stdout,
            "{:<16} {:<12} {:<8} {:<5} {}",
            agents,
            rule.kind,
            rule.scope,
            rule.order,
            rule.path.display()
        )?;
    }
    Ok(())
}

fn print_hooks(hooks: &[tendi_core::HookRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<8} {:<22} {:<7} {:<12} {}",
        "agent", "event", "enabled", "hash", "command"
    )?;
    for hook in hooks.iter().take(120) {
        writeln!(
            stdout,
            "{:<8} {:<22} {:<7} {:<12} {}",
            agent_label(hook.agent),
            hook.event,
            hook.enabled,
            &hook.trust_hash[..12.min(hook.trust_hash.len())],
            hook.command.as_deref().unwrap_or("-")
        )?;
    }
    Ok(())
}

fn print_mcp(servers: &[tendi_core::McpServerRecord]) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(
        stdout,
        "{:<8} {:<24} {:<12} {:<12} {}",
        "agent", "name", "transport", "status", "path"
    )?;
    for server in servers {
        writeln!(
            stdout,
            "{:<8} {:<24} {:<12} {:<12} {}",
            agent_label(server.agent),
            server.name,
            server.transport,
            server.status,
            server.path.display()
        )?;
    }
    Ok(())
}

fn agent_label(agent: tendi_core::AgentKind) -> &'static str {
    agent.label()
}

fn print_summary(report: &ScanReport<LegacyRuleScan>) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "agents: {}", report.agents.agents.len())?;
    writeln!(stdout, "skills: {}", report.skills.skills.len())?;
    writeln!(stdout, "sessions: {}", report.sessions.sessions.len())?;
    writeln!(stdout, "rules: {}", report.rules.rules.len())?;
    writeln!(stdout, "hooks: {}", report.hooks.hooks.len())?;
    writeln!(stdout, "mcp servers: {}", report.mcp.servers.len())?;
    writeln!(stdout, "roots: {}", report.skills.roots.len())?;
    writeln!(
        stdout,
        "db: {}",
        tendi_core::storage::default_db_path()?.display()
    )?;

    let warning_count = report.skills.warnings.len()
        + report.sessions.warnings.len()
        + report.rules.warnings.len()
        + report.hooks.warnings.len()
        + report.mcp.warnings.len();
    if warning_count > 0 {
        writeln!(stdout, "warnings: {warning_count}")?;
        for warning in report
            .skills
            .warnings
            .iter()
            .chain(report.sessions.warnings.iter())
            .chain(report.rules.warnings.iter())
            .chain(report.hooks.warnings.iter())
            .chain(report.mcp.warnings.iter())
        {
            writeln!(stdout, "- {warning}")?;
        }
    }
    Ok(())
}

fn run_changeset(
    changeset: tendi_core::skills::ChangeSet,
    dry_run: bool,
    yes: bool,
    cwd: &std::path::Path,
    skill_paths: &[std::path::PathBuf],
) -> Result<bool> {
    println!("{}", tendi_core::skills::format_changeset(&changeset));
    if dry_run {
        return Ok(false);
    }

    if !yes && !confirm("Apply these changes? [y/N] ")? {
        println!("aborted");
        return Ok(false);
    }

    let store = tendi_core::storage::Store::open_default()?;
    let _resources = tendi_core::coordination::ResourceReservation::acquire(&[
        tendi_core::coordination::ResourceRequest::named(
            store.path(),
            tendi_core::coordination::shared_projection_key("skills"),
        ),
        tendi_core::coordination::ResourceRequest::files(
            tendi_core::skills::changeset_resource_paths(&changeset),
        )?,
    ])?;
    let materialization = tendi_core::skills::SkillWriteTransaction::prepare(skill_paths)?;
    if let Err(error) = tendi_core::skills::apply_changes(&changeset) {
        if let Err(rollback_error) = materialization.rollback() {
            return Err(anyhow::anyhow!(
                "{error:#}; skill materialization rollback failed: {rollback_error:#}"
            ));
        }
        return Err(error);
    }
    materialization.commit();
    if !changeset.changes.is_empty() {
        invalidate_skills_projection(&store, cwd)?;
    }
    println!("applied");
    Ok(true)
}

fn maybe_offer_bundled_skill(command: &Command) -> Result<()> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Ok(());
    }
    if matches!(
        command,
        Command::Skills {
            command: SkillCommand::Guide { .. }
        } | Command::Setup {
            command: SetupCommand::Skills { .. }
        } | Command::Sessions {
            command: SessionCommand::Current { .. }
                | SessionCommand::Transcript { current: true, .. }
        }
    ) {
        return Ok(());
    }
    let status = tendi_core::bundled_skill::status(tendi_core::AgentKind::Shared)?;
    if !status.should_prompt {
        return Ok(());
    }

    println!("Tendi can install a small agent skill for searching sessions and managing skills.");
    if confirm_default_yes("Install it for your coding agents? [Y/n] ")? {
        let report =
            tendi_core::bundled_skill::install(tendi_core::AgentKind::Shared, false, false)?;
        println!("installed: {}", report.status.target.display());
    } else {
        tendi_core::bundled_skill::dismiss_prompt()?;
    }
    Ok(())
}

fn print_bundled_skill_install_plan(
    plan: &tendi_core::bundled_skill::BundledSkillInstallPlan,
) -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "action: {}", plan.action)?;
    writeln!(stdout, "target: {}", plan.target.display())?;
    for change in &plan.changes.changes {
        let operation = if change.before.is_some() { "M" } else { "A" };
        writeln!(stdout, "{operation} {}", change.path.display())?;
    }
    if plan.requires_overwrite {
        writeln!(stdout, "requires: --overwrite")?;
    }
    Ok(())
}

fn confirm(prompt: &str) -> Result<bool> {
    let mut stdout = std::io::stdout().lock();
    write!(stdout, "{prompt}")?;
    stdout.flush()?;

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    Ok(matches!(input.trim(), "y" | "Y" | "yes" | "YES"))
}

fn confirm_default_yes(prompt: &str) -> Result<bool> {
    let mut stdout = std::io::stdout().lock();
    write!(stdout, "{prompt}")?;
    stdout.flush()?;

    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    Ok(input.trim().is_empty() || matches!(input.trim(), "y" | "Y" | "yes" | "YES"))
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
