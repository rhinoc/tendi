use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use serde_json::Value;

use crate::{
    analytics::{AnalyticsCapabilities, SessionAnalyticsRecord},
    hooks::{HookDeleteRequest, HookRecord, HookSetEnabledRequest, HookSourceMatch},
    mcp::{McpProbeCache, McpProbeRequest, McpServerRecord, McpSetEnabledRequest},
    rules::{self, RuleRecord},
    session_skills::{Evidence, SkillEvidenceCandidate},
    sessions::{
        self, SessionMetadata, SessionRecord, SessionScanCache, SessionTokenUsage,
        SessionWatchExpansion, SessionWatchTarget,
    },
    skills::{AgentKind, FileChange, SkillPath, SkillRoot, SkillVisibility},
    transcript::TranscriptItem,
};

mod antigravity;
mod antigravity_sessions;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod cursor;
mod cursor_native_sessions;
pub(crate) mod cursor_sessions;
pub(crate) mod shared;
mod unknown;

#[derive(Debug)]
pub(crate) struct MissingSyncEntry(pub String);
impl std::fmt::Display for MissingSyncEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl std::error::Error for MissingSyncEntry {}

pub(crate) struct ProviderContext {
    pub home: Option<PathBuf>,
    project_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ProviderSkillTarget {
    pub id: &'static str,
    pub display_name: &'static str,
    pub listed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionPathRole {
    Other,
    Transcript,
    Metadata,
    Index,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionMessageKind {
    User,
    Assistant,
    Context,
}

pub(crate) fn default_session_message_kind(value: &Value) -> Option<SessionMessageKind> {
    let role = value
        .get("role")
        .or_else(|| value.pointer("/message/role"))
        .or_else(|| value.pointer("/payload/role"))
        .and_then(Value::as_str)?;
    match role {
        "user" => Some(SessionMessageKind::User),
        "assistant" => Some(SessionMessageKind::Assistant),
        _ => None,
    }
}

impl ProviderContext {
    pub(crate) fn new(cwd: &Path) -> Self {
        Self::with_additional_project_dirs(cwd, &[])
    }

    pub(crate) fn with_additional_project_dirs(
        cwd: &Path,
        additional_project_dirs: &[PathBuf],
    ) -> Self {
        #[cfg(test)]
        crate::test_support::ensure_isolated_environment();

        let mut project_dirs = project_dirs(cwd);
        for directory in additional_project_dirs {
            let directory = directory
                .canonicalize()
                .unwrap_or_else(|_| directory.to_path_buf());
            if !project_dirs.contains(&directory) {
                project_dirs.push(directory);
            }
        }
        Self {
            home: dirs::home_dir(),
            project_dirs,
        }
    }

    pub(crate) fn project_dirs(&self) -> &[PathBuf] {
        &self.project_dirs
    }
}

pub(crate) trait AgentProvider: Sync {
    fn kind(&self) -> AgentKind;

    fn storage_key(&self) -> &'static str;

    fn discoverable(&self) -> bool {
        false
    }

    fn matches_name(&self, _normalized: &str) -> bool {
        false
    }

    fn display_name(&self) -> Option<&'static str> {
        None
    }

    fn app_bundle_path(&self) -> Option<&'static str> {
        None
    }

    fn executable_names(&self) -> &'static [&'static str] {
        &[]
    }

    fn executable_path(&self, ctx: &ProviderContext) -> Option<PathBuf> {
        self.executable_names()
            .iter()
            .find_map(|name| crate::agents::which(name))
            .or_else(|| {
                self.default_executable_path(ctx)
                    .filter(|path| path.is_file())
            })
    }

    fn default_executable_path(&self, _ctx: &ProviderContext) -> Option<PathBuf> {
        None
    }

    fn config_indicates_installation(&self) -> bool {
        true
    }

    fn config_dir(&self, _ctx: &ProviderContext) -> Option<PathBuf> {
        None
    }

    fn config_home(&self, home: &Path) -> PathBuf {
        home.to_path_buf()
    }

    #[cfg(test)]
    fn config_home_for_test(&self, home: &Path, _override_home: &Path) -> PathBuf {
        self.config_home(home)
    }

    fn projection_directories(&self) -> &'static [&'static str] {
        &[]
    }

    fn projection_candidate_files(&self, _domain: &str, _ancestor: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    fn global_projection_candidate_files(&self, _domain: &str, _home: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    fn projection_candidate_is_file(&self, _path: &Path) -> bool {
        false
    }

    fn session_scan_priority(&self, _root: &Path) -> Option<u8> {
        None
    }

    fn is_session_candidate_path(&self, _path: &Path) -> bool {
        false
    }

    fn is_session_transcript_path(&self, path: &Path) -> bool {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("jsonl"))
    }

    fn is_compressed_session_transcript(&self, _path: &Path) -> bool {
        false
    }

    fn session_path_role(&self, path: &Path) -> SessionPathRole {
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            SessionPathRole::Transcript
        } else {
            SessionPathRole::Other
        }
    }

    fn session_scan_source_paths(&self, path: &Path) -> Vec<PathBuf> {
        vec![path.to_path_buf()]
    }

    fn session_scan_cache_scope(&self) -> Box<dyn std::any::Any> {
        Box::new(())
    }

    fn session_scan_source_state_current(
        &self,
        _path: &Path,
        _cached_mtime: i64,
        _cached_size: i64,
    ) -> Option<bool> {
        None
    }

    fn session_scan_source_index_state(&self, _path: &Path) -> Option<(i64, i64)> {
        None
    }

    fn session_message_kind(&self, value: &Value) -> Option<SessionMessageKind> {
        default_session_message_kind(value)
    }

    fn skill_visibility_metadata(
        &self,
        _skill_dir: &Path,
        _skill_file: &Path,
        _frontmatter: Option<&serde_yaml::Value>,
    ) -> Result<SkillProviderMetadata> {
        Ok(SkillProviderMetadata::default())
    }

    fn effective_skill_visibility(
        &self,
        tendi_visibility: Option<SkillVisibility>,
        provider_visibility: SkillVisibility,
        _root: &SkillRoot,
    ) -> SkillVisibility {
        crate::skills::combine_skill_visibility(tendi_visibility, provider_visibility)
    }

    fn skill_backup_exclusion_reason(&self, _path: &SkillPath) -> Option<&'static str> {
        None
    }

    fn skill_frontmatter_visibility_key(&self) -> Option<&'static str> {
        None
    }

    fn skill_dir_is_managed_plugin_cache(&self, _skill_dir: &Path) -> bool {
        false
    }

    fn plan_skill_visibility(
        &self,
        _skill_dir: &Path,
        _visibility: SkillVisibility,
        _update_provider_config: bool,
    ) -> Result<Vec<FileChange>> {
        Ok(Vec::new())
    }

    /// All physical resources mutated when applying this provider's skill policy.
    /// The installation directory covers its manifest and provider-owned children.
    fn skill_mutation_resource_paths(
        &self,
        skill_dir: &Path,
        _update_provider_config: bool,
    ) -> Vec<PathBuf> {
        vec![skill_dir.to_path_buf()]
    }

    fn is_managed_skill_file(&self, _relative_path: &str) -> bool {
        false
    }

    fn normalize_skill_file_for_merge(
        &self,
        _relative_path: &str,
        _local: Option<&str>,
        _base: Option<&str>,
        _incoming: Option<&str>,
        _visibility: SkillVisibility,
    ) -> Option<(Option<String>, Option<String>, Option<String>)> {
        None
    }

    fn skill_roots(&self, _ctx: &ProviderContext) -> Vec<SkillRoot> {
        Vec::new()
    }

    fn global_skill_root(&self, _home: &Path) -> Option<PathBuf> {
        None
    }

    fn global_backup_root(&self, home: &Path) -> Option<PathBuf> {
        self.global_skill_root(home)
            .and_then(|path| path.parent().map(Path::to_path_buf))
    }

    fn backup_global_source_key(&self, path: &Path) -> Option<String> {
        self.global_backup_root(&dirs::home_dir()?)
            .and_then(|root| path.strip_prefix(root).ok())
            .and_then(|relative| relative.to_str())
            .map(str::to_string)
    }

    fn restore_global_source_path(&self, relative: &str) -> Option<PathBuf> {
        let relative = Path::new(relative);
        if relative.as_os_str().is_empty()
            || relative.is_absolute()
            || relative
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return None;
        }
        Some(self.global_backup_root(&dirs::home_dir()?)?.join(relative))
    }

    fn project_skill_root(&self, _cwd: &Path) -> Option<PathBuf> {
        None
    }

    fn skill_targets(&self) -> &'static [ProviderSkillTarget] {
        &[]
    }

    fn global_skill_root_for_target(&self, _target: &str, home: &Path) -> Option<PathBuf> {
        self.global_skill_root(home)
    }

    fn skill_scope_for_root(&self, _root: &Path, _home: Option<&Path>) -> Option<&'static str> {
        None
    }

    fn skill_scan_depth(&self) -> usize {
        4
    }

    fn skill_install_target_id(&self, _root: &Path) -> &'static str {
        self.storage_key()
    }

    fn supports_skill_visibility(&self) -> bool {
        true
    }

    fn bundled_skill_files(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn config_profile_path(
        &self,
        _home: &Path,
        _agent_home: &Path,
        _name: &str,
    ) -> Option<PathBuf> {
        None
    }

    fn config_profile_format(&self) -> Option<&'static str> {
        None
    }

    fn config_files(
        &self,
        _home: &Path,
        _agent_home: &Path,
    ) -> Vec<crate::config::AgentConfigFile> {
        Vec::new()
    }

    fn config_file_for_path(
        &self,
        _home: &Path,
        _agent_home: &Path,
        _path: &Path,
    ) -> Option<crate::config::AgentConfigFile> {
        None
    }

    fn config_order(&self) -> usize {
        usize::MAX
    }

    fn scan_sessions(
        &self,
        _ctx: &ProviderContext,
        _sessions: &mut Vec<SessionRecord>,
        _warnings: &mut Vec<String>,
        _cache: Option<&SessionScanCache>,
    ) -> Result<()> {
        Ok(())
    }

    fn session_roots(&self, _ctx: &ProviderContext) -> Vec<PathBuf> {
        Vec::new()
    }

    fn current_session_env_key(&self) -> Option<&'static str> {
        None
    }

    fn current_session_transcript(
        &self,
        _ctx: &ProviderContext,
        _id: &str,
        _env: &BTreeMap<String, String>,
    ) -> Result<Option<PathBuf>> {
        bail!(
            "current sessions are not supported for {}",
            self.storage_key()
        )
    }

    fn session_watch_targets(&self, _root: &Path) -> Option<(Vec<SessionWatchTarget>, bool)> {
        None
    }

    fn session_watch_expansion(
        &self,
        _dynamic_roots: &[PathBuf],
        _event_path: &Path,
    ) -> Option<SessionWatchExpansion> {
        None
    }

    fn session_watch_source_path(&self, _event_path: &Path) -> Option<PathBuf> {
        None
    }

    fn collect_additional_session_paths(
        &self,
        _root: &Path,
        _session_paths: &mut std::collections::BTreeSet<PathBuf>,
    ) -> bool {
        false
    }

    fn global_rule_locations(&self, _ctx: &ProviderContext) -> Vec<(&'static str, PathBuf)> {
        Vec::new()
    }

    fn scan_rules(
        &self,
        _ctx: &ProviderContext,
        _rules: &mut Vec<RuleRecord>,
        _warnings: &mut Vec<String>,
    ) {
    }

    fn resume_session_command(&self, _session: &SessionRecord) -> Option<SessionCommand> {
        None
    }

    fn session_app_resume_supported(&self, _path: &Path) -> bool {
        false
    }

    fn session_resume_repair_commands(&self, _session: &SessionRecord) -> Vec<SessionCommand> {
        Vec::new()
    }

    fn session_archive_state(&self, _path: &Path, _id: &str) -> Option<bool> {
        None
    }

    fn session_archive_supported(&self, _path: &Path) -> bool {
        false
    }

    fn session_resumable(&self, _path: &Path, _id: &str) -> bool {
        true
    }

    fn read_session_transcript(
        &self,
        _path: &Path,
        _id: &str,
    ) -> Option<Result<crate::transcript::TranscriptScan>> {
        None
    }

    fn session_archive_resource_paths(&self, _path: &Path) -> Vec<PathBuf> {
        Vec::new()
    }

    fn set_session_archived(&self, _session: &SessionRecord, _archived: bool) -> Result<PathBuf> {
        bail!(
            "session archiving is not supported for {}",
            self.storage_key()
        )
    }

    fn assistant_ask_command(&self, _workspace: &Path, _prompt: &str) -> Option<SessionCommand> {
        None
    }

    fn resume_target_from_transcript_value(
        &self,
        _path: &Path,
        _value: &Value,
    ) -> Option<&'static str> {
        None
    }

    fn accepts_session_app_url(&self, _url: &str) -> bool {
        false
    }

    fn active_session_writer(&self, _session: &SessionRecord) -> Result<Option<SessionWriter>> {
        Ok(None)
    }

    fn session_writer_is_app(&self, _session: &SessionRecord, _writer: &SessionWriter) -> bool {
        false
    }

    fn session_writer_process(&self, _writer: &SessionWriter) -> Option<i32> {
        None
    }

    fn session_ownership_paths(&self, _ctx: &ProviderContext, _roots: &[PathBuf]) -> Vec<PathBuf> {
        Vec::new()
    }

    fn owns_session_process(&self, _executable: &Path) -> bool {
        false
    }

    fn held_sessions(
        &self,
        _ctx: &ProviderContext,
        _roots: &[PathBuf],
        _processes: &mut crate::session_ownership::processes::Processes,
    ) -> Result<std::collections::BTreeSet<crate::session_ownership::HeldSession>> {
        Ok(Default::default())
    }

    fn release_held_session(&self, _ctx: &ProviderContext, _session: &SessionRecord) -> Result<()> {
        bail!(
            "releasing an in-use session is not supported for {}",
            self.storage_key()
        )
    }

    fn validate_session_resume(&self, _session: &SessionRecord) -> Result<()> {
        Ok(())
    }

    fn session_requires_rescan(&self, _session: &SessionRecord) -> Option<bool> {
        None
    }

    fn session_line_has_content(&self, _prefix: &str) -> Option<bool> {
        None
    }

    fn session_line_requires_metadata_parse(
        &self,
        _prefix: &str,
        _meta: &SessionMetadata,
    ) -> Option<bool> {
        None
    }

    fn session_user_message(&self, _value: &Value) -> Option<String> {
        None
    }

    fn session_transcript_title_overrides_index(&self) -> bool {
        false
    }

    fn update_session_metadata(
        &self,
        _value: &Value,
        _meta: &mut SessionMetadata,
        _deduplicated_usage: &mut BTreeMap<String, SessionTokenUsage>,
    ) {
    }

    fn config_profile_key(&self) -> Option<&'static str> {
        None
    }

    fn skill_target_aliases(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    fn apply_config_profile(&self, _command: &mut SessionCommand, _profile: &str) -> Result<()> {
        Ok(())
    }

    fn parse_transcript_value(&self, value: &Value, items: &mut Vec<TranscriptItem>);

    fn transcript_internal_context_markers(
        &self,
    ) -> &'static [crate::transcript::InternalContextMarker] {
        &[]
    }

    fn transcript_inherited_history_start_ordinal(&self, _value: &Value) -> Option<u64> {
        None
    }

    fn append_transcript_metadata(
        &self,
        _path: &Path,
        _items: &mut Vec<TranscriptItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn append_transcript_metadata_from_store(
        &self,
        path: &Path,
        items: &mut Vec<TranscriptItem>,
    ) -> Result<()> {
        self.append_transcript_metadata(path, items)
    }

    fn enrich_transcript_tools_from_store(
        &self,
        _path: &Path,
        _items: &mut Vec<TranscriptItem>,
    ) -> Result<()> {
        Ok(())
    }

    fn transcript_metadata_store_path(&self, _path: &Path) -> Option<PathBuf> {
        None
    }

    fn transcript_search_hint(&self, _line: &str) -> bool {
        true
    }

    /// Provider-owned version of its line-independent searchable message parser.
    /// None keeps unknown formats on the full rebuild path.
    fn transcript_search_append_version(&self) -> Option<&'static str> {
        None
    }

    fn transcript_cacheable(&self) -> bool {
        true
    }

    fn recognizes_transcript(&self, _value: &Value) -> bool {
        false
    }

    fn session_supports_append_cache(&self) -> bool {
        false
    }

    fn infer_session_project(&self, _path: &Path, project: Option<PathBuf>) -> Option<PathBuf> {
        project
    }

    fn normalize_session_project(&self, project: PathBuf) -> PathBuf {
        project
    }

    fn infer_meta_project(&self, _value: &Value) -> Option<PathBuf> {
        None
    }

    fn session_id_from_path(&self, path: &Path) -> Option<String> {
        path.file_stem()
            .and_then(|name| name.to_str())
            .map(str::to_string)
    }

    fn session_parent_id_from_path(&self, _path: &Path) -> Option<String> {
        None
    }

    fn session_project_aliases(&self, _path: &str) -> Vec<String> {
        Vec::new()
    }

    fn uses_shared_skill_layout(&self) -> bool {
        false
    }

    fn scan_explicit_session_path(
        &self,
        _path: &Path,
        _sessions: &mut Vec<SessionRecord>,
        _cache: Option<&SessionScanCache>,
    ) -> Result<bool> {
        Ok(false)
    }

    fn analytics_capabilities(&self) -> AnalyticsCapabilities {
        AnalyticsCapabilities {
            token_usage: false,
            reasoning_tokens: false,
            explicit_runs: false,
            duration: false,
            rate_limit_history: false,
        }
    }

    fn analytics_model_hint(&self, _session: &SessionRecord) -> Option<String> {
        None
    }

    fn analytics_parser_version(&self) -> u32 {
        crate::analytics::ANALYTICS_PARSER_VERSION
    }

    fn analytics_infers_single_model(&self) -> bool {
        true
    }

    fn analytics_cost(
        &self,
        _model: &str,
        _usage: crate::analytics::AnalyticsTokenUsage,
    ) -> Option<crate::analytics::AnalyticsCost> {
        None
    }

    fn analytics_pricing_revision(&self, _model: &str) -> Option<String> {
        None
    }

    fn parse_analytics_line(&self, _line: &str, _record: &mut SessionAnalyticsRecord) {}

    fn extract_skill_tool_payloads<'a>(&self, _value: &'a Value) -> Vec<(&'a Value, Evidence)> {
        Vec::new()
    }

    fn extract_session_skill_evidence(&self, _value: &Value) -> Vec<SkillEvidenceCandidate> {
        Vec::new()
    }

    fn extract_session_skill_evidence_from_source(
        &self,
        _path: &Path,
    ) -> Result<Vec<SkillEvidenceCandidate>> {
        Ok(Vec::new())
    }

    fn scan_mcp(
        &self,
        _ctx: &ProviderContext,
        _servers: &mut Vec<McpServerRecord>,
        _warnings: &mut Vec<String>,
        _probe_cache: &mut McpProbeCache,
    ) -> Result<()> {
        Ok(())
    }

    fn probe_mcp(
        &self,
        _request: &McpProbeRequest,
        _current: &McpServerRecord,
        _probe_cache: &mut McpProbeCache,
    ) -> Result<McpServerRecord> {
        bail!(
            "MCP connection check is not supported for {}",
            self.storage_key()
        )
    }

    fn prepare_mcp_probe(&self, _servers: &[McpServerRecord]) {}

    fn set_mcp_enabled(&self, _request: &McpSetEnabledRequest) -> Result<()> {
        bail!(
            "MCP enable/disable is not supported for {}",
            self.storage_key()
        )
    }

    fn backup_mcp_entry(
        &self,
        _path: &Path,
        _server_path: &[String],
        _name: &str,
    ) -> Result<Value> {
        bail!("MCP entry sync is not supported for {}", self.storage_key())
    }

    fn restore_mcp_entry(
        &self,
        _path: &Path,
        _server_path: &[String],
        _name: &str,
        _entry: &Value,
    ) -> Result<String> {
        bail!(
            "MCP entry restore is not supported for {}",
            self.storage_key()
        )
    }

    fn mcp_status_after_toggle(&self, enabled: bool) -> &'static str;

    fn remove_mcp_entry(
        &self,
        _path: &Path,
        _server_path: &[String],
        _name: &str,
    ) -> Result<String> {
        bail!(
            "MCP entry removal is not supported for {}",
            self.storage_key()
        )
    }

    fn delete_hooks(&self, _requests: &[HookDeleteRequest], _source: &str) -> Result<String> {
        bail!("hook deletion is not supported for {}", self.storage_key())
    }

    fn set_hooks_enabled(
        &self,
        _requests: &[HookSetEnabledRequest],
        _source: &str,
    ) -> Result<String> {
        bail!(
            "hook enable/disable is not supported for {}",
            self.storage_key()
        )
    }

    fn backup_hook_entry(&self, _path: &Path, _identity: &HookSourceMatch) -> Result<Value> {
        bail!(
            "hook entry sync is not supported for {}",
            self.storage_key()
        )
    }

    fn restore_hook_entry(
        &self,
        _path: &Path,
        _identity: &HookSourceMatch,
        _entry: &Value,
    ) -> Result<String> {
        bail!(
            "hook entry restore is not supported for {}",
            self.storage_key()
        )
    }

    fn hook_source_preview(
        &self,
        _content: &str,
        _identity: &HookSourceMatch,
    ) -> Option<(Option<u32>, String)> {
        None
    }

    fn hook_read_only_reason(&self, path: &Path) -> Option<&'static str> {
        self.managed_hook_path(path)
            .then_some("this hook source is read-only")
    }

    fn scan_hooks(
        &self,
        _ctx: &ProviderContext,
        _scanned_files: &mut HashSet<PathBuf>,
        _hooks: &mut Vec<HookRecord>,
        _warnings: &mut Vec<String>,
    ) {
    }

    fn scan_hook_source_for_review(
        &self,
        _path: &Path,
        _hooks: &mut Vec<HookRecord>,
        _warnings: &mut Vec<String>,
    ) -> bool {
        false
    }

    fn apply_hook_review_states(&self, _hooks: &mut [HookRecord], _ctx: &ProviderContext) {}

    fn managed_hook_path(&self, _path: &Path) -> bool {
        false
    }

    fn is_global_hook_path(&self, _path: &Path) -> bool {
        false
    }

    fn uses_tendi_hook_review_state(&self) -> bool {
        true
    }

    fn disables_hooks_from_config(&self, _value: &Value) -> bool {
        false
    }

    fn parse_hook_file(
        &self,
        _path: &Path,
        _source: &str,
        _trust_hash: &str,
        _hooks: &mut Vec<HookRecord>,
        _warnings: &mut Vec<String>,
    ) -> bool {
        false
    }

    fn hook_review_metadata(
        &self,
        _path: &Path,
        _event: &str,
        _group_index: usize,
        _handler_index: usize,
        _matcher: Option<&str>,
        _command: Option<&str>,
        _configured_timeout: Option<u64>,
        _is_async: bool,
        _status_message: Option<&str>,
        _additional_context_limit: Option<usize>,
    ) -> (Option<String>, Option<String>) {
        (None, None)
    }

    fn hook_review_resource_paths(&self, source: &Path) -> Result<Vec<PathBuf>> {
        Ok(vec![source.to_path_buf()])
    }

    fn review_hook(&self, _hook: &HookRecord) -> Result<()> {
        bail!("this hook does not support review")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SkillProviderMetadata {
    pub allow_implicit_invocation: Option<bool>,
    pub enabled: Option<bool>,
    pub disable_model_invocation: Option<bool>,
    pub provider_visibility: SkillVisibility,
}

impl Default for SkillProviderMetadata {
    fn default() -> Self {
        Self {
            allow_implicit_invocation: None,
            enabled: None,
            disable_model_invocation: None,
            provider_visibility: SkillVisibility::Auto,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionCommand {
    pub executable: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionResumePlan {
    pub agent: AgentKind,
    pub display_name: String,
    pub command: SessionCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWriter {
    pub lock_path: PathBuf,
}

static SHARED: shared::SharedProvider = shared::SharedProvider;
static CODEX: codex::CodexProvider = codex::CodexProvider;
static CURSOR: cursor::CursorProvider = cursor::CursorProvider;
static CLAUDE: claude::ClaudeProvider = claude::ClaudeProvider;
static ANTIGRAVITY: antigravity::AntigravityProvider = antigravity::AntigravityProvider;
static UNKNOWN: unknown::UnknownProvider = unknown::UnknownProvider;

pub(crate) fn all_providers() -> Vec<&'static dyn AgentProvider> {
    vec![&SHARED, &CODEX, &CURSOR, &CLAUDE, &ANTIGRAVITY, &UNKNOWN]
}

/// Providers whose frontmatter policy is materialized into a skill's
/// `SKILL.md`. Shared skill directories are consumed by both Claude and
/// Cursor, regardless of which provider discovered the directory.
pub(crate) fn skill_frontmatter_visibility_providers(
    agent: AgentKind,
) -> Vec<&'static dyn AgentProvider> {
    if !agent_provider(agent).supports_skill_visibility() {
        return Vec::new();
    }
    let kinds = match agent {
        AgentKind::Unknown => vec![AgentKind::Claude, AgentKind::Cursor],
        _ => vec![agent, AgentKind::Claude, AgentKind::Cursor],
    };
    let mut providers = Vec::new();
    for kind in kinds {
        let provider = agent_provider(kind);
        if providers
            .iter()
            .all(|current: &&'static dyn AgentProvider| current.kind() != provider.kind())
        {
            providers.push(provider);
        }
    }
    providers
}

/// Providers whose files are an installation overlay rather than source
/// content. These files are regenerated from Tendi/provider policy after a
/// source update and must not make a source revision look locally modified.
pub(crate) fn skill_overlay_providers(agent: AgentKind) -> Vec<&'static dyn AgentProvider> {
    let kinds = match agent {
        AgentKind::Codex | AgentKind::Antigravity => vec![agent],
        AgentKind::Cursor | AgentKind::Claude => vec![agent, AgentKind::Codex],
        AgentKind::Shared => vec![AgentKind::Shared, AgentKind::Codex],
        AgentKind::Unknown => vec![
            AgentKind::Shared,
            AgentKind::Codex,
            AgentKind::Cursor,
            AgentKind::Claude,
            AgentKind::Antigravity,
        ],
    };
    let mut providers = Vec::new();
    for kind in kinds {
        let provider = agent_provider(kind);
        if providers
            .iter()
            .all(|current: &&'static dyn AgentProvider| current.kind() != provider.kind())
        {
            providers.push(provider);
        }
    }
    providers
}

/// Providers whose current visibility policy applies to a skill directory.
/// Shared manifests can be consumed through both frontmatter and provider
/// overlays, so scanning checks the owners of both policy forms.
pub(crate) fn skill_visibility_providers(agent: AgentKind) -> Vec<&'static dyn AgentProvider> {
    let mut providers = skill_frontmatter_visibility_providers(agent);
    for provider in skill_overlay_providers(agent) {
        if providers
            .iter()
            .all(|current: &&'static dyn AgentProvider| current.kind() != provider.kind())
        {
            providers.push(provider);
        }
    }
    providers
}

pub(crate) fn skill_frontmatter_visibility_keys(agent: AgentKind) -> Vec<&'static str> {
    let mut keys = Vec::new();
    for provider in skill_frontmatter_visibility_providers(agent) {
        if let Some(key) = provider.skill_frontmatter_visibility_key()
            && !keys.contains(&key)
        {
            keys.push(key);
        }
    }
    keys
}

pub(crate) fn is_managed_skill_file(agent: AgentKind, relative_path: &str) -> bool {
    skill_overlay_providers(agent)
        .into_iter()
        .any(|provider| provider.is_managed_skill_file(relative_path))
}

pub(crate) fn normalize_skill_file_for_merge(
    agent: AgentKind,
    relative_path: &str,
    local: Option<&str>,
    base: Option<&str>,
    incoming: Option<&str>,
    visibility: SkillVisibility,
) -> Option<(Option<String>, Option<String>, Option<String>)> {
    skill_overlay_providers(agent)
        .into_iter()
        .find_map(|provider| {
            provider.normalize_skill_file_for_merge(
                relative_path,
                local,
                base,
                incoming,
                visibility,
            )
        })
}

pub(crate) fn agent_provider(agent: AgentKind) -> &'static dyn AgentProvider {
    all_providers()
        .into_iter()
        .find(|provider| provider.kind() == agent)
        .unwrap_or(&UNKNOWN)
}

pub fn session_root_priority(root: &Path) -> u8 {
    all_providers()
        .into_iter()
        .find_map(|provider| provider.session_scan_priority(root))
        .unwrap_or(3)
}

pub(crate) fn agent_providers() -> Vec<&'static dyn AgentProvider> {
    all_providers()
        .into_iter()
        .filter(|provider| provider.discoverable())
        .collect()
}

pub(crate) fn skill_target_uses_shared_layout(target: &str) -> bool {
    if matches!(target, "shared" | "universal") {
        return true;
    }
    let canonical = canonical_skill_target_alias(target).unwrap_or(target);
    all_providers()
        .into_iter()
        .find(|provider| {
            provider
                .skill_targets()
                .iter()
                .any(|skill_target| skill_target.id == canonical)
        })
        .is_some_and(|provider| provider.uses_shared_skill_layout())
}

pub(crate) fn session_roots(cwd: &Path) -> Vec<PathBuf> {
    let ctx = ProviderContext::new(cwd);
    agent_providers()
        .into_iter()
        .flat_map(|provider| provider.session_roots(&ctx))
        .collect()
}

pub fn plan_session_resume(session: &SessionRecord) -> Result<SessionResumePlan> {
    let Some(provider) = agent_providers()
        .into_iter()
        .find(|provider| provider.kind() == session.agent)
    else {
        bail!(
            "{} sessions cannot be resumed from a terminal",
            agent_display_name(session.agent)
        );
    };
    provider.validate_session_resume(session)?;
    let Some(command) = provider.resume_session_command(session) else {
        bail!(
            "{} does not expose a supported CLI resume command",
            provider
                .display_name()
                .unwrap_or_else(|| agent_display_name(session.agent))
        );
    };
    Ok(SessionResumePlan {
        agent: session.agent,
        display_name: provider
            .display_name()
            .unwrap_or_else(|| agent_display_name(session.agent))
            .to_string(),
        command,
    })
}

pub fn plan_assistant_ask(
    agent: AgentKind,
    workspace: &Path,
    prompt: &str,
) -> Result<SessionCommand> {
    let provider = agent_provider(agent);
    provider
        .assistant_ask_command(workspace, prompt)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{} does not expose a supported assistant command",
                agent_display_name(agent)
            )
        })
}

pub fn active_session_writer(session: &SessionRecord) -> Result<Option<SessionWriter>> {
    agent_provider(session.agent).active_session_writer(session)
}

pub fn session_writer_is_app(session: &SessionRecord, writer: &SessionWriter) -> bool {
    agent_provider(session.agent).session_writer_is_app(session, writer)
}

pub fn session_writer_process(session: &SessionRecord, writer: &SessionWriter) -> Option<i32> {
    agent_provider(session.agent).session_writer_process(writer)
}

pub fn session_resume_repair_commands(session: &SessionRecord) -> Vec<SessionCommand> {
    agent_provider(session.agent).session_resume_repair_commands(session)
}

pub fn session_archive_state(agent: AgentKind, path: &Path, id: &str) -> Option<bool> {
    agent_provider(agent).session_archive_state(path, id)
}

pub fn session_archive_supported(agent: AgentKind, path: &Path) -> bool {
    agent_provider(agent).session_archive_supported(path)
}

pub fn session_app_resume_supported(agent: AgentKind, path: &Path) -> bool {
    agent_provider(agent).session_app_resume_supported(path)
}

pub fn session_resumable(agent: AgentKind, path: &Path, id: &str) -> bool {
    agent_provider(agent).session_resumable(path, id)
}

pub fn session_archive_resource_paths(agent: AgentKind, path: &Path) -> Vec<PathBuf> {
    agent_provider(agent).session_archive_resource_paths(path)
}

pub fn set_session_archived(session: &SessionRecord, archived: bool) -> Result<PathBuf> {
    agent_provider(session.agent).set_session_archived(session, archived)
}

pub fn release_held_session(session: &SessionRecord) -> Result<()> {
    let cwd = session.project.as_deref().unwrap_or_else(|| Path::new("."));
    agent_provider(session.agent).release_held_session(&ProviderContext::new(cwd), session)
}

pub fn accepts_session_app_url(url: &str) -> bool {
    agent_providers()
        .into_iter()
        .any(|provider| provider.accepts_session_app_url(url))
}

pub fn config_profile_key(agent: AgentKind) -> Option<&'static str> {
    agent_provider(agent).config_profile_key()
}

pub(crate) fn canonical_skill_target_alias(value: &str) -> Option<&'static str> {
    agent_providers().into_iter().find_map(|provider| {
        provider
            .skill_target_aliases()
            .iter()
            .find_map(|(alias, target)| (*alias == value).then_some(*target))
    })
}

pub fn apply_session_config_profile(
    agent: AgentKind,
    command: &mut SessionCommand,
    profile: &str,
) -> Result<()> {
    agent_provider(agent).apply_config_profile(command, profile)
}

pub fn parse_agent(value: &str) -> Result<AgentKind> {
    let normalized = value
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect::<String>();
    all_providers()
        .into_iter()
        .find(|provider| provider.matches_name(&normalized))
        .map(|provider| provider.kind())
        .ok_or_else(|| anyhow::anyhow!("unknown agent target {value}"))
}

fn absolute_project(session: &SessionRecord) -> Option<PathBuf> {
    session
        .project
        .as_ref()
        .filter(|path| path.is_absolute())
        .cloned()
}

fn agent_display_name(agent: AgentKind) -> &'static str {
    agent_provider(agent).display_name().unwrap_or_default()
}

fn push_skill_root(roots: &mut Vec<SkillRoot>, path: PathBuf, scope: &str, agent: AgentKind) {
    push_skill_root_with_plugin(roots, path, scope, agent, None, None);
}

fn push_skill_root_with_plugin(
    roots: &mut Vec<SkillRoot>,
    path: PathBuf,
    scope: &str,
    agent: AgentKind,
    plugin_id: Option<String>,
    plugin_enabled: Option<bool>,
) {
    if path.is_dir() && !roots.iter().any(|root| root.path == path) {
        roots.push(SkillRoot {
            path,
            scope: scope.to_string(),
            agent,
            plugin_id,
            plugin_enabled,
        });
    }
}

fn project_dirs(cwd: &Path) -> Vec<PathBuf> {
    let ancestors = cwd.ancestors().collect::<Vec<_>>();
    let root = ancestors
        .iter()
        .find(|path| path.join(".git").exists())
        .copied()
        .unwrap_or(cwd);

    let mut dirs = Vec::new();
    for ancestor in cwd.ancestors() {
        dirs.push(ancestor.to_path_buf());
        if ancestor == root {
            break;
        }
    }
    dirs.reverse();
    dirs
}

#[cfg(test)]
#[path = "providers_tests.rs"]
mod tests;
