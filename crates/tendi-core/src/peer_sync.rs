use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    net::{SocketAddr, UdpSocket},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::{
    SkillInstallScope, SkillTarget,
    skills::SkillSourceRecord,
    storage::{PromptWrite, Store},
};

pub const PEER_SYNC_PROTOCOL_VERSION: u32 = 1;
pub const DEFAULT_LISTEN_ADDR: &str = "0.0.0.0:17890";
pub const MAX_SKILL_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_SKILL_FILES: usize = 1_000;
pub const MAX_BLOB_BYTES: u64 = 50 * 1024 * 1024;

static RANDOM_FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PeerSyncRole {
    #[default]
    Off,
    Main,
    Peer,
}

impl PeerSyncRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Main => "main",
            Self::Peer => "peer",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "main" => Ok(Self::Main),
            "peer" => Ok(Self::Peer),
            other => bail!("unsupported peer sync role `{other}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSyncCategories {
    #[serde(default = "default_true")]
    pub skills: bool,
    #[serde(default)]
    pub mcp: bool,
    #[serde(default = "default_true")]
    pub rules: bool,
    #[serde(default)]
    pub hooks: bool,
    #[serde(default = "default_true")]
    pub prompts: bool,
}

fn default_true() -> bool {
    true
}

impl Default for PeerSyncCategories {
    fn default() -> Self {
        Self {
            skills: true,
            mcp: false,
            rules: true,
            hooks: false,
            prompts: true,
        }
    }
}

impl PeerSyncCategories {
    pub fn all() -> Self {
        Self {
            skills: true,
            mcp: true,
            rules: true,
            hooks: true,
            prompts: true,
        }
    }
    pub fn includes(&self, kind: SyncItemKind) -> bool {
        match kind {
            SyncItemKind::Skill => self.skills,
            SyncItemKind::Mcp => self.mcp,
            SyncItemKind::Hook => self.hooks,
            SyncItemKind::Rule => self.rules,
            SyncItemKind::Prompt => self.prompts,
        }
    }

    pub fn intersection(&self, other: &Self) -> Self {
        Self {
            skills: self.skills && other.skills,
            mcp: self.mcp && other.mcp,
            rules: self.rules && other.rules,
            hooks: self.hooks && other.hooks,
            prompts: self.prompts && other.prompts,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerSyncConfig {
    pub device_id: String,
    pub role: PeerSyncRole,
    pub listen_addr: String,
    pub remote_url: String,
    pub sync_token: String,
    pub current_rev: u64,
    pub last_synced_at: Option<i64>,
    pub categories: PeerSyncCategories,
    pub updated_at: i64,
}

impl PeerSyncConfig {
    pub fn default_for_new_device() -> Self {
        Self {
            device_id: generate_device_id(),
            role: PeerSyncRole::Off,
            listen_addr: DEFAULT_LISTEN_ADDR.to_string(),
            remote_url: String::new(),
            sync_token: String::new(),
            current_rev: 0,
            last_synced_at: None,
            categories: PeerSyncCategories::default(),
            updated_at: 0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.device_id.trim().is_empty() {
            bail!("sync device_id must not be empty");
        }
        match self.role {
            PeerSyncRole::Off => {}
            PeerSyncRole::Main => {
                validate_listen_addr(&self.listen_addr)?;
                if self.sync_token.trim().is_empty() {
                    bail!("main sync role requires a sync token");
                }
            }
            PeerSyncRole::Peer => {
                normalize_remote_url(&self.remote_url)?;
                if self.sync_token.trim().is_empty() {
                    bail!("peer sync role requires a sync token");
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SyncItemKind {
    Skill,
    Mcp,
    Hook,
    Rule,
    Prompt,
}

impl SyncItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skill => "skill",
            Self::Mcp => "mcp",
            Self::Hook => "hook",
            Self::Rule => "rule",
            Self::Prompt => "prompt",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "skill" => Ok(Self::Skill),
            "mcp" => Ok(Self::Mcp),
            "hook" => Ok(Self::Hook),
            "rule" => Ok(Self::Rule),
            "prompt" => Ok(Self::Prompt),
            other => bail!("unsupported sync item kind `{other}`"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncSkillFile {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SyncItemMetadata {
    #[serde(rename_all = "camelCase")]
    Skill {
        target: String,
        folder: String,
        files: Vec<SyncSkillFile>,
    },
    #[serde(rename_all = "camelCase")]
    Mcp {
        agent: String,
        source_key: String,
        entry_key: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        entry_selector: Vec<String>,
        blob_sha256: String,
        size: u64,
    },
    #[serde(rename_all = "camelCase")]
    Hook {
        agent: String,
        source_key: String,
        entry_key: String,
        blob_sha256: String,
        size: u64,
    },
    #[serde(rename_all = "camelCase")]
    Rule {
        agent: String,
        source_key: String,
        blob_sha256: String,
        size: u64,
    },
    #[serde(rename_all = "camelCase")]
    Prompt {
        prompt_id: String,
        blob_sha256: String,
        size: u64,
    },
}

impl SyncItemMetadata {
    pub fn kind(&self) -> SyncItemKind {
        match self {
            Self::Skill { .. } => SyncItemKind::Skill,
            Self::Mcp { .. } => SyncItemKind::Mcp,
            Self::Hook { .. } => SyncItemKind::Hook,
            Self::Rule { .. } => SyncItemKind::Rule,
            Self::Prompt { .. } => SyncItemKind::Prompt,
        }
    }

    pub fn required_blobs(&self) -> Vec<(String, u64)> {
        match self {
            Self::Skill { files, .. } => files
                .iter()
                .map(|file| (file.sha256.clone(), file.size))
                .collect(),
            Self::Mcp {
                blob_sha256, size, ..
            }
            | Self::Hook {
                blob_sha256, size, ..
            }
            | Self::Rule {
                blob_sha256, size, ..
            }
            | Self::Prompt {
                blob_sha256, size, ..
            } => vec![(blob_sha256.clone(), *size)],
        }
    }

    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Skill {
                target,
                folder,
                files,
            } => {
                if target.trim().is_empty() {
                    bail!("skill metadata is missing target");
                }
                validate_single_folder_name(folder)?;
                if files.is_empty() {
                    bail!("skill metadata has no files");
                }
                let mut seen = BTreeSet::new();
                for file in files {
                    safe_relative_path(&file.path)?;
                    validate_sha256(&file.sha256)?;
                    if !seen.insert(&file.path) {
                        bail!("skill metadata has duplicate file path {}", file.path);
                    }
                }
            }
            Self::Mcp {
                agent,
                source_key,
                entry_key,
                entry_selector,
                blob_sha256,
                ..
            } => {
                crate::providers::parse_agent(agent)
                    .with_context(|| format!("unknown MCP provider `{agent}`"))?;
                safe_relative_path(source_key)?;
                if entry_key.trim().is_empty() {
                    bail!("MCP metadata is missing entry_key");
                }
                if entry_selector.iter().any(|part| part.is_empty()) {
                    bail!("MCP metadata has empty entry_selector component");
                }
                validate_sha256(blob_sha256)?;
            }
            Self::Hook {
                agent,
                source_key,
                entry_key,
                blob_sha256,
                ..
            } => {
                crate::providers::parse_agent(agent)
                    .with_context(|| format!("unknown hook provider `{agent}`"))?;
                safe_relative_path(source_key)?;
                if entry_key.trim().is_empty() {
                    bail!("hook metadata is missing entry_key");
                }
                validate_sha256(blob_sha256)?;
            }
            Self::Rule {
                agent,
                source_key,
                blob_sha256,
                ..
            } => {
                crate::providers::parse_agent(agent)
                    .with_context(|| format!("unknown rule provider `{agent}`"))?;
                safe_relative_path(source_key)?;
                validate_sha256(blob_sha256)?;
            }
            Self::Prompt {
                prompt_id,
                blob_sha256,
                ..
            } => {
                if prompt_id.trim().is_empty() {
                    bail!("prompt metadata is missing prompt_id");
                }
                validate_sha256(blob_sha256)?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncItemRecord {
    pub entity_id: String,
    pub kind: SyncItemKind,
    pub logical_key: String,
    pub display_name: String,
    pub metadata: SyncItemMetadata,
    pub content_sha256: String,
    pub base_sha256: String,
    pub main_rev: u64,
    pub deleted: bool,
    pub base_deleted: bool,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncActivityRecord {
    pub id: i64,
    pub created_at: i64,
    pub direction: String,
    pub kind: String,
    pub entity_id: String,
    pub display_name: String,
    pub action: String,
    pub detail: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncPromptPayload {
    id: String,
    title: String,
    tags: Vec<String>,
    body: String,
}

#[derive(Debug, Clone)]
pub enum BlobSource {
    File(PathBuf),
    Bytes(Vec<u8>),
}

#[derive(Debug, Default)]
pub struct LocalAssetSnapshot {
    pub items: BTreeMap<String, ScannedSyncItem>,
    pub blobs: BTreeMap<String, BlobSource>,
}

#[derive(Debug, Clone)]
pub struct ScannedSyncItem {
    pub entity_id: String,
    pub kind: SyncItemKind,
    pub logical_key: String,
    pub display_name: String,
    pub metadata: SyncItemMetadata,
    pub content_sha256: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireHelloResponse {
    pub service: String,
    pub protocol_version: u32,
    pub device_id: String,
    pub machine_name: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSyncMain {
    pub device_id: String,
    pub machine_name: String,
    pub address: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSyncEndpoint {
    pub label: String,
    pub address: String,
    pub pair_uri: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCatalogItem {
    pub entity_id: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncCatalog {
    pub skills: Vec<SyncCatalogItem>,
    pub mcp: Vec<SyncCatalogItem>,
    pub rules: Vec<SyncCatalogItem>,
    pub hooks: Vec<SyncCatalogItem>,
    pub prompts: Vec<SyncCatalogItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireStatusResponse {
    pub protocol_version: u32,
    pub device_id: String,
    pub current_rev: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireEventsResponse {
    pub current_rev: u64,
    pub changed: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WirePeerItem {
    pub entity_id: String,
    pub kind: SyncItemKind,
    pub logical_key: String,
    pub display_name: String,
    pub metadata: SyncItemMetadata,
    pub content_sha256: String,
    pub deleted: bool,
    pub base_sha256: String,
    pub base_deleted: bool,
}

impl From<&SyncItemRecord> for WirePeerItem {
    fn from(record: &SyncItemRecord) -> Self {
        Self {
            entity_id: record.entity_id.clone(),
            kind: record.kind,
            logical_key: record.logical_key.clone(),
            display_name: record.display_name.clone(),
            metadata: record.metadata.clone(),
            content_sha256: record.content_sha256.clone(),
            deleted: record.deleted,
            base_sha256: record.base_sha256.clone(),
            base_deleted: record.base_deleted,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireMainItem {
    pub entity_id: String,
    pub kind: SyncItemKind,
    pub logical_key: String,
    pub display_name: String,
    pub metadata: SyncItemMetadata,
    pub content_sha256: String,
    pub deleted: bool,
    pub main_rev: u64,
}

impl From<&SyncItemRecord> for WireMainItem {
    fn from(record: &SyncItemRecord) -> Self {
        Self {
            entity_id: record.entity_id.clone(),
            kind: record.kind,
            logical_key: record.logical_key.clone(),
            display_name: record.display_name.clone(),
            metadata: record.metadata.clone(),
            content_sha256: record.content_sha256.clone(),
            deleted: record.deleted,
            main_rev: record.main_rev,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireReconcileRequest {
    pub peer_device_id: String,
    pub peer_last_rev: u64,
    pub categories: PeerSyncCategories,
    #[serde(default)]
    pub excluded_ids: Vec<String>,
    pub items: Vec<WirePeerItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum WireReconcileAction {
    #[serde(rename_all = "camelCase")]
    Ack {
        entity_id: String,
        main_rev: u64,
        content_sha256: String,
        deleted: bool,
    },
    #[serde(rename_all = "camelCase")]
    PullFromMain { item: WireMainItem },
    #[serde(rename_all = "camelCase")]
    MainWins { item: WireMainItem },
    #[serde(rename_all = "camelCase")]
    PushToMain {
        entity_id: String,
        missing_blobs: Vec<String>,
    },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireReconcileResponse {
    pub main_device_id: String,
    pub main_rev: u64,
    pub actions: Vec<WireReconcileAction>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCommitRequest {
    pub peer_device_id: String,
    pub items: Vec<WirePeerItem>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCommitResult {
    pub entity_id: String,
    pub status: String,
    pub main_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<WireMainItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WireCommitResponse {
    pub main_rev: u64,
    pub results: Vec<WireCommitResult>,
}

#[derive(Debug, Clone)]
pub struct AppliedMutation {
    pub kind: SyncItemKind,
    pub mutated_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeDecision {
    Ack,
    PullFromMain,
    PushToMain,
    MainWins,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemState<'a> {
    pub deleted: bool,
    pub content_sha256: &'a str,
}

impl<'a> ItemState<'a> {
    pub fn absent() -> Self {
        Self {
            deleted: true,
            content_sha256: "",
        }
    }

    pub fn from_record(record: &'a SyncItemRecord) -> Self {
        if record.deleted {
            Self::absent()
        } else {
            Self {
                deleted: false,
                content_sha256: record.content_sha256.as_str(),
            }
        }
    }
}

/// Deterministic 3-way merge where `main` automatically wins on concurrent edits.
pub fn decide_three_way(
    main_state: &ItemState<'_>,
    peer_state: &ItemState<'_>,
    peer_base: &ItemState<'_>,
) -> MergeDecision {
    if peer_state == main_state {
        return MergeDecision::Ack;
    }
    let peer_changed = peer_state != peer_base;
    let main_changed = main_state != peer_base;
    match (peer_changed, main_changed) {
        (false, true) => MergeDecision::PullFromMain,
        (true, false) => MergeDecision::PushToMain,
        (true, true) => MergeDecision::MainWins,
        // Unreachable because peer_state != main_state implies at least one differs from peer_base.
        (false, false) => MergeDecision::Ack,
    }
}

pub fn generate_sync_token() -> String {
    random_hex_bytes(32)
}

pub fn generate_device_id() -> String {
    format!("dev-{}", random_hex_bytes(8))
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

pub fn validate_listen_addr(value: &str) -> Result<SocketAddr> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        bail!("listen address is required (for example 0.0.0.0:17890)");
    }
    trimmed
        .parse::<SocketAddr>()
        .with_context(|| format!("invalid listen address `{trimmed}` (expected ip:port)"))
}

pub fn parse_pair_uri(value: &str) -> Option<(String, String)> {
    let trimmed = value.trim();
    let rest = trimmed.strip_prefix("tendi-sync://")?;
    let (raw_addr, raw_token) = rest.rsplit_once('#')?;
    let token = raw_token.trim();
    if token.is_empty() {
        return None;
    }
    let normalized = normalize_remote_url(raw_addr).ok()?;
    Some((normalized, token.to_string()))
}

pub fn format_pair_uri(host_port: &str, token: &str) -> String {
    format!("tendi-sync://{host_port}#{token}")
}

pub fn current_machine_name() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(output) = Command::new("/usr/sbin/scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            if output.status.success() {
                let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !name.is_empty() {
                    return name;
                }
            }
        }
    }
    if let Ok(output) = Command::new("hostname").output() {
        if output.status.success() {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    "Tendi".to_string()
}

pub fn local_sync_endpoints(port: u16, token: &str) -> Vec<LocalSyncEndpoint> {
    let mut endpoints = Vec::new();
    let mut seen_ips = BTreeSet::new();

    if let Some(ts_ip) = tailscale_self_ipv4() {
        if seen_ips.insert(ts_ip.clone()) {
            let address = format!("{ts_ip}:{port}");
            endpoints.push(LocalSyncEndpoint {
                label: "Tailscale".to_string(),
                pair_uri: format_pair_uri(&address, token),
                address,
            });
        }
    }

    if let Some(lan_ip) = detect_local_lan_ipv4() {
        if seen_ips.insert(lan_ip.clone()) {
            let address = format!("{lan_ip}:{port}");
            endpoints.push(LocalSyncEndpoint {
                label: "LAN".to_string(),
                pair_uri: format_pair_uri(&address, token),
                address,
            });
        }
    }

    endpoints
}

pub fn discover_sync_mains(own_device_id: &str, default_port: u16) -> Vec<DiscoveredSyncMain> {
    let own_ts = own_device_id.to_string();
    let own_lan = own_device_id.to_string();

    let ts_handle = thread::spawn(move || discover_via_tailscale(&own_ts, default_port));
    let lan_handle = thread::spawn(move || discover_via_bonjour(&own_lan));

    let mut found = Vec::new();
    if let Ok(lan_items) = lan_handle.join() {
        found.extend(lan_items);
    }
    if let Ok(ts_items) = ts_handle.join() {
        found.extend(ts_items);
    }

    let mut seen_addresses = BTreeSet::new();
    found.retain(|item| seen_addresses.insert(item.address.clone()));
    found.sort_by(|left, right| {
        left.machine_name
            .cmp(&right.machine_name)
            .then(left.source.cmp(&right.source))
            .then(left.address.cmp(&right.address))
    });
    found
}

fn probe_sync_hello(base_url: &str, timeout: Duration) -> Option<WireHelloResponse> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .timeout(timeout)
        .build();
    let response = agent
        .get(&format!("{base_url}/sync/v1/hello"))
        .call()
        .ok()?;
    let hello: WireHelloResponse = decode_json_response(response, "sync hello").ok()?;
    if hello.service == "tendi-sync" && hello.protocol_version == PEER_SYNC_PROTOCOL_VERSION {
        Some(hello)
    } else {
        None
    }
}

fn find_tailscale_binary() -> Option<PathBuf> {
    for candidate in [
        "tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ] {
        let path = Path::new(candidate);
        if path.is_absolute() {
            if path.is_file() {
                return Some(path.to_path_buf());
            }
        } else if Command::new(candidate)
            .arg("version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            return Some(PathBuf::from(candidate));
        }
    }
    None
}

fn tailscale_status_json() -> Option<serde_json::Value> {
    let binary = find_tailscale_binary()?;
    let output = Command::new(binary)
        .args(["status", "--json"])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

fn tailscale_self_ipv4() -> Option<String> {
    let status = tailscale_status_json()?;
    status
        .get("Self")?
        .get("TailscaleIPs")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str())
        .find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())
        .map(str::to_string)
}

fn discover_via_tailscale(own_device_id: &str, default_port: u16) -> Vec<DiscoveredSyncMain> {
    let Some(status) = tailscale_status_json() else {
        return Vec::new();
    };
    let Some(peers) = status.get("Peer").and_then(|v| v.as_object()) else {
        return Vec::new();
    };

    let mut targets = Vec::new();
    for peer in peers.values() {
        if !peer.get("Online").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(ip) = peer
            .get("TailscaleIPs")
            .and_then(|v| v.as_array())
            .and_then(|ips| {
                ips.iter()
                    .filter_map(|v| v.as_str())
                    .find(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())
            })
        else {
            continue;
        };
        let fallback_name = peer
            .get("HostName")
            .and_then(|v| v.as_str())
            .unwrap_or(ip)
            .to_string();
        targets.push((format!("http://{ip}:{default_port}"), fallback_name));
    }

    let mut handles = Vec::with_capacity(targets.len());
    for (base_url, fallback_name) in targets {
        let own = own_device_id.to_string();
        handles.push(thread::spawn(move || {
            let hello = probe_sync_hello(&base_url, Duration::from_millis(650))?;
            if hello.device_id == own {
                return None;
            }
            let machine_name = if hello.machine_name.trim().is_empty() {
                fallback_name
            } else {
                hello.machine_name
            };
            Some(DiscoveredSyncMain {
                device_id: hello.device_id,
                machine_name,
                address: base_url,
                source: "tailscale".to_string(),
            })
        }));
    }

    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}

fn detect_local_lan_ipv4() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("1.1.1.1:80").ok()?;
    let addr = socket.local_addr().ok()?;
    match addr.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => {
            // Skip Tailscale CGNAT range 100.64.0.0/10 when looking for LAN IP.
            let octets = v4.octets();
            if octets[0] == 100 && (64..=127).contains(&octets[1]) {
                return None;
            }
            Some(v4.to_string())
        }
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn discover_via_bonjour(own_device_id: &str) -> Vec<DiscoveredSyncMain> {
    let instance_names = browse_bonjour_instances(Duration::from_millis(1200));
    if instance_names.is_empty() {
        return Vec::new();
    }

    let mut handles = Vec::with_capacity(instance_names.len());
    for instance in instance_names {
        let own = own_device_id.to_string();
        handles.push(thread::spawn(move || {
            let (host, port) = lookup_bonjour_instance(&instance, Duration::from_millis(900))?;
            let host = host.trim_end_matches('.');
            let base_url = format!("http://{host}:{port}");
            let hello = probe_sync_hello(&base_url, Duration::from_millis(650))?;
            if hello.device_id == own {
                return None;
            }
            Some(DiscoveredSyncMain {
                device_id: hello.device_id,
                machine_name: if hello.machine_name.trim().is_empty() {
                    instance
                } else {
                    hello.machine_name
                },
                address: base_url,
                source: "lan".to_string(),
            })
        }));
    }

    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn discover_via_bonjour(_own_device_id: &str) -> Vec<DiscoveredSyncMain> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn browse_bonjour_instances(timeout: Duration) -> Vec<String> {
    let output = run_timed_command(
        "/usr/bin/dns-sd",
        &["-B", "_tendi-sync._tcp", "local."],
        timeout,
    );
    let mut names = BTreeSet::new();
    for line in output.lines() {
        // Format: "14:30:00.123  Add        2   14 local.               _tendi-sync._tcp.    Instance Name"
        if let Some((_, after_type)) = line.split_once("_tendi-sync._tcp.") {
            let name = after_type.trim();
            if !name.is_empty() && line.contains(" Add ") {
                names.insert(name.to_string());
            }
        }
    }
    names.into_iter().collect()
}

#[cfg(target_os = "macos")]
fn lookup_bonjour_instance(instance: &str, timeout: Duration) -> Option<(String, u16)> {
    let output = run_timed_command(
        "/usr/bin/dns-sd",
        &["-L", instance, "_tendi-sync._tcp", "local."],
        timeout,
    );
    for line in output.lines() {
        // Format: "... can be reached at Host-Name.local.:17890 (interface 14)"
        if let Some((_, rest)) = line.split_once("can be reached at ") {
            let host_port = rest.split_whitespace().next()?;
            let (host, port_str) = host_port.rsplit_once(':')?;
            let port: u16 = port_str.parse().ok()?;
            return Some((host.to_string(), port));
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn run_timed_command(program: &str, args: &[&str], duration: Duration) -> String {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return String::new();
    };
    let reader = thread::spawn(move || {
        let mut buf = String::new();
        let _ = stdout.read_to_string(&mut buf);
        buf
    });
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    let _ = child.kill();
    let _ = child.wait();
    reader.join().unwrap_or_default()
}

pub fn normalize_remote_url(value: &str) -> Result<String> {
    let trimmed = value.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("main address is required (for example 100.64.0.1:17890)");
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = url::Url::parse(&candidate)
        .with_context(|| format!("invalid main address `{trimmed}`"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("main address must use http or https");
    }
    if parsed.host_str().is_none() {
        bail!("main address must include a host or IP");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("main address must not embed credentials; use the sync token instead");
    }
    Ok(candidate.trim_end_matches('/').to_string())
}

pub fn blob_cache_dir_for_db(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("sync-blobs")
}

pub fn conflict_backup_dir_for_db(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("sync-conflicts")
}

pub fn compress_blob(raw: &[u8]) -> Result<Vec<u8>> {
    if raw.len() as u64 > MAX_BLOB_BYTES {
        bail!("sync blob exceeds {} bytes", MAX_BLOB_BYTES);
    }
    zstd::encode_all(raw, 3).context("failed to compress sync blob")
}

pub fn decompress_and_verify_blob(encoded: &[u8], expected_sha256: &str) -> Result<Vec<u8>> {
    validate_sha256(expected_sha256)?;
    let decoder = zstd::stream::Decoder::new(encoded).context("invalid zstd sync blob")?;
    let mut raw = Vec::new();
    decoder
        .take(MAX_BLOB_BYTES + 1)
        .read_to_end(&mut raw)
        .context("failed to decompress sync blob")?;
    if raw.len() as u64 > MAX_BLOB_BYTES {
        bail!("decompressed sync blob exceeds {} bytes", MAX_BLOB_BYTES);
    }
    let actual = sha256_hex(&raw);
    if actual != expected_sha256 {
        bail!("sync blob integrity check failed: expected {expected_sha256}, got {actual}");
    }
    Ok(raw)
}

pub fn write_cached_blob(cache_dir: &Path, sha256: &str, raw: &[u8]) -> Result<PathBuf> {
    validate_sha256(sha256)?;
    if sha256_hex(raw) != sha256 {
        bail!("sync blob content does not match sha256 {sha256}");
    }
    fs::create_dir_all(cache_dir)?;
    let path = cache_dir.join(sha256);
    if !path.is_file() {
        atomic_write_bytes(&path, raw)?;
    }
    Ok(path)
}

pub fn read_cached_blob(cache_dir: &Path, sha256: &str) -> Result<Option<Vec<u8>>> {
    validate_sha256(sha256)?;
    let path = cache_dir.join(sha256);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path)?;
    if sha256_hex(&bytes) != sha256 {
        let _ = fs::remove_file(&path);
        return Ok(None);
    }
    Ok(Some(bytes))
}

pub fn read_blob_from_source(source: &BlobSource, sha256: &str) -> Result<Option<Vec<u8>>> {
    validate_sha256(sha256)?;
    let bytes = match source {
        BlobSource::File(path) => match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        },
        BlobSource::Bytes(bytes) => bytes.clone(),
    };
    if sha256_hex(&bytes) == sha256 {
        Ok(Some(bytes))
    } else {
        Ok(None)
    }
}

pub fn read_blob_from_snapshot_or_cache(
    snapshot: &LocalAssetSnapshot,
    cache_dir: &Path,
    sha256: &str,
) -> Result<Option<Vec<u8>>> {
    validate_sha256(sha256)?;
    if let Some(source) = snapshot.blobs.get(sha256) {
        if let Some(bytes) = read_blob_from_source(source, sha256)? {
            return Ok(Some(bytes));
        }
    }
    read_cached_blob(cache_dir, sha256)
}

pub fn has_blob(snapshot: &LocalAssetSnapshot, cache_dir: &Path, sha256: &str) -> bool {
    if validate_sha256(sha256).is_err() {
        return false;
    }
    snapshot.blobs.contains_key(sha256) || cache_dir.join(sha256).is_file()
}

pub fn prune_stale_blob_cache(cache_dir: &Path, max_age_secs: u64) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if now
            .duration_since(modified)
            .is_ok_and(|age| age.as_secs() > max_age_secs)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Scan all enabled global configuration assets directly from live local sources.
pub fn scan_local_assets(
    store: &Store,
    cwd: &Path,
    categories: &PeerSyncCategories,
) -> Result<LocalAssetSnapshot> {
    let mut snapshot = LocalAssetSnapshot::default();
    if categories.skills {
        scan_local_skills(cwd, &mut snapshot)?;
    }
    if categories.mcp {
        scan_local_mcp(cwd, &mut snapshot)?;
    }
    if categories.hooks {
        scan_local_hooks(cwd, &mut snapshot)?;
    }
    if categories.rules {
        scan_local_rules(cwd, &mut snapshot)?;
    }
    if categories.prompts {
        scan_local_prompts(store, &mut snapshot)?;
    }
    Ok(snapshot)
}

/// Scan all global configuration assets for the UI selection catalog, regardless of current
/// category or item exclusions.
pub fn scan_sync_catalog(store: &Store, cwd: &Path) -> Result<SyncCatalog> {
    let snapshot = scan_local_assets(store, cwd, &PeerSyncCategories::all())?;
    let mut catalog = SyncCatalog::default();
    for item in snapshot.items.into_values() {
        let (label, detail) = catalog_display(&item);
        let entry = SyncCatalogItem {
            entity_id: item.entity_id,
            label,
            detail,
        };
        match item.kind {
            SyncItemKind::Skill => catalog.skills.push(entry),
            SyncItemKind::Mcp => catalog.mcp.push(entry),
            SyncItemKind::Rule => catalog.rules.push(entry),
            SyncItemKind::Hook => catalog.hooks.push(entry),
            SyncItemKind::Prompt => catalog.prompts.push(entry),
        }
    }
    let sort_items = |list: &mut Vec<SyncCatalogItem>| {
        list.sort_by(|left, right| {
            left.label
                .to_ascii_lowercase()
                .cmp(&right.label.to_ascii_lowercase())
                .then(left.entity_id.cmp(&right.entity_id))
        });
    };
    sort_items(&mut catalog.skills);
    sort_items(&mut catalog.mcp);
    sort_items(&mut catalog.rules);
    sort_items(&mut catalog.hooks);
    sort_items(&mut catalog.prompts);
    Ok(catalog)
}

fn catalog_display(item: &ScannedSyncItem) -> (String, String) {
    match &item.metadata {
        SyncItemMetadata::Skill { target, .. } => (item.display_name.clone(), target.clone()),
        SyncItemMetadata::Mcp {
            agent, entry_key, ..
        } => (entry_key.clone(), agent.clone()),
        SyncItemMetadata::Hook { agent, .. } => (item.display_name.clone(), agent.clone()),
        SyncItemMetadata::Rule {
            agent, source_key, ..
        } => (source_key.clone(), agent.clone()),
        SyncItemMetadata::Prompt { .. } => (item.display_name.clone(), String::new()),
    }
}

/// Reconcile a fresh local asset scan into `sync_items`.
/// Excluded items are skipped cleanly and never generate delete tombstones.
/// Returns `(snapshot, changed, updated_config_rev)`.
pub fn refresh_local_sync_items(
    store: &Store,
    cwd: &Path,
    config: &PeerSyncConfig,
) -> Result<(LocalAssetSnapshot, bool, u64)> {
    let snapshot = scan_local_assets(store, cwd, &config.categories)?;
    let excluded = store.list_sync_exclusions()?;
    let existing_list = store.list_sync_items()?;
    let mut existing_by_id = existing_list
        .into_iter()
        .map(|item| (item.entity_id.clone(), item))
        .collect::<BTreeMap<_, _>>();

    let now = unix_now();
    let is_main = config.role == PeerSyncRole::Main;
    let mut next_rev = config.current_rev;
    let mut dirty = Vec::new();
    let mut changed = false;

    for (entity_id, scanned) in &snapshot.items {
        if excluded.contains(entity_id) {
            existing_by_id.remove(entity_id);
            continue;
        }
        match existing_by_id.remove(entity_id) {
            Some(mut prev) => {
                let state_changed =
                    prev.deleted || prev.content_sha256 != scanned.content_sha256;
                let display_changed =
                    prev.display_name != scanned.display_name || prev.metadata != scanned.metadata;
                if state_changed || display_changed {
                    prev.logical_key = scanned.logical_key.clone();
                    prev.display_name = scanned.display_name.clone();
                    prev.metadata = scanned.metadata.clone();
                    prev.content_sha256 = scanned.content_sha256.clone();
                    prev.deleted = false;
                    prev.updated_at = now;
                    if is_main && state_changed {
                        next_rev += 1;
                        prev.main_rev = next_rev;
                        prev.base_sha256 = scanned.content_sha256.clone();
                        prev.base_deleted = false;
                    }
                    changed |= state_changed;
                    dirty.push(prev);
                }
            }
            None => {
                if is_main {
                    next_rev += 1;
                }
                let record = SyncItemRecord {
                    entity_id: scanned.entity_id.clone(),
                    kind: scanned.kind,
                    logical_key: scanned.logical_key.clone(),
                    display_name: scanned.display_name.clone(),
                    metadata: scanned.metadata.clone(),
                    content_sha256: scanned.content_sha256.clone(),
                    base_sha256: if is_main {
                        scanned.content_sha256.clone()
                    } else {
                        String::new()
                    },
                    main_rev: if is_main { next_rev } else { 0 },
                    deleted: false,
                    base_deleted: !is_main,
                    updated_at: now,
                };
                changed = true;
                dirty.push(record);
            }
        }
    }

    // Any previously tracked non-deleted item in an enabled category that disappeared locally
    // becomes a tombstone, unless it is excluded.
    for (_, mut missing) in existing_by_id {
        if !config.categories.includes(missing.kind)
            || missing.deleted
            || excluded.contains(&missing.entity_id)
        {
            continue;
        }
        missing.deleted = true;
        missing.content_sha256.clear();
        missing.updated_at = now;
        if is_main {
            next_rev += 1;
            missing.main_rev = next_rev;
            missing.base_sha256.clear();
            missing.base_deleted = true;
        }
        changed = true;
        dirty.push(missing);
    }

    if !dirty.is_empty() {
        store.upsert_sync_items(&dirty)?;
    }
    if is_main && next_rev != config.current_rev {
        store.update_peer_sync_revision(next_rev, None)?;
    }
    Ok((snapshot, changed, next_rev))
}

/// Main-side reconcile handler: computes deterministic 3-way actions for a peer.
pub fn handle_main_reconcile(
    store: &Store,
    cwd: &Path,
    db_path: &Path,
    request: &WireReconcileRequest,
) -> Result<WireReconcileResponse> {
    let config = store.peer_sync_config()?;
    if config.role != PeerSyncRole::Main {
        bail!("this device is not configured as the sync main");
    }
    let (snapshot, _, main_rev) = refresh_local_sync_items(store, cwd, &config)?;
    let effective_categories = config.categories.intersection(&request.categories);
    let mut excluded = store.list_sync_exclusions()?;
    excluded.extend(request.excluded_ids.iter().cloned());
    let cache_dir = blob_cache_dir_for_db(db_path);

    let main_items = store
        .list_sync_items()?
        .into_iter()
        .filter(|item| {
            effective_categories.includes(item.kind) && !excluded.contains(&item.entity_id)
        })
        .map(|item| (item.entity_id.clone(), item))
        .collect::<BTreeMap<_, _>>();
    let peer_items = request
        .items
        .iter()
        .filter(|item| {
            effective_categories.includes(item.kind) && !excluded.contains(&item.entity_id)
        })
        .map(|item| (item.entity_id.clone(), item))
        .collect::<BTreeMap<_, _>>();

    let all_ids = main_items
        .keys()
        .chain(peer_items.keys())
        .cloned()
        .collect::<BTreeSet<_>>();

    let mut actions = Vec::new();
    for entity_id in all_ids {
        let main_item = main_items.get(&entity_id);
        let peer_item = peer_items.get(&entity_id).copied();

        let main_state = main_item
            .map(ItemState::from_record)
            .unwrap_or_else(ItemState::absent);
        let peer_state = peer_item
            .map(|item| {
                if item.deleted {
                    ItemState::absent()
                } else {
                    ItemState {
                        deleted: false,
                        content_sha256: item.content_sha256.as_str(),
                    }
                }
            })
            .unwrap_or_else(ItemState::absent);
        let peer_base = peer_item
            .map(|item| {
                if item.base_deleted {
                    ItemState::absent()
                } else {
                    ItemState {
                        deleted: false,
                        content_sha256: item.base_sha256.as_str(),
                    }
                }
            })
            .unwrap_or_else(ItemState::absent);

        match decide_three_way(&main_state, &peer_state, &peer_base) {
            MergeDecision::Ack => {
                if let Some(main_record) = main_item {
                    let peer_needs_ack = peer_item.is_none_or(|peer| {
                        peer.base_deleted != main_record.deleted
                            || peer.base_sha256 != main_record.content_sha256
                    });
                    if peer_needs_ack {
                        actions.push(WireReconcileAction::Ack {
                            entity_id,
                            main_rev: main_record.main_rev,
                            content_sha256: main_record.content_sha256.clone(),
                            deleted: main_record.deleted,
                        });
                    }
                }
            }
            MergeDecision::PullFromMain => {
                if let Some(main_record) = main_item {
                    actions.push(WireReconcileAction::PullFromMain {
                        item: WireMainItem::from(main_record),
                    });
                }
            }
            MergeDecision::MainWins => {
                if let Some(main_record) = main_item {
                    actions.push(WireReconcileAction::MainWins {
                        item: WireMainItem::from(main_record),
                    });
                }
            }
            MergeDecision::PushToMain => {
                if let Some(peer) = peer_item {
                    let missing_blobs = if peer.deleted {
                        Vec::new()
                    } else {
                        peer.metadata
                            .required_blobs()
                            .into_iter()
                            .map(|(sha, _)| sha)
                            .filter(|sha| !has_blob(&snapshot, &cache_dir, sha))
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect()
                    };
                    actions.push(WireReconcileAction::PushToMain {
                        entity_id,
                        missing_blobs,
                    });
                }
            }
        }
    }

    Ok(WireReconcileResponse {
        main_device_id: config.device_id,
        main_rev,
        actions,
    })
}

/// Main-side commit handler: validates optimistic concurrency and applies peer mutations.
/// Returns `(response, mutated_paths_and_kinds)`.
pub fn handle_main_commit(
    store: &Store,
    cwd: &Path,
    db_path: &Path,
    request: &WireCommitRequest,
) -> Result<(WireCommitResponse, Vec<AppliedMutation>)> {
    let config = store.peer_sync_config()?;
    if config.role != PeerSyncRole::Main {
        bail!("this device is not configured as the sync main");
    }
    let (snapshot, _, mut main_rev) = refresh_local_sync_items(store, cwd, &config)?;
    let main_excluded = store.list_sync_exclusions()?;
    let cache_dir = blob_cache_dir_for_db(db_path);
    let mut main_items = store
        .list_sync_items()?
        .into_iter()
        .map(|item| (item.entity_id.clone(), item))
        .collect::<BTreeMap<_, _>>();

    let now = unix_now();
    let mut results = Vec::new();
    let mut updated_records = Vec::new();
    let mut activities = Vec::new();
    let mut mutations = Vec::new();

    for peer_item in &request.items {
        if !config.categories.includes(peer_item.kind)
            || main_excluded.contains(&peer_item.entity_id)
        {
            results.push(WireCommitResult {
                entity_id: peer_item.entity_id.clone(),
                status: "excluded".to_string(),
                main_rev,
                item: None,
                error: None,
            });
            continue;
        }
        if !peer_item.deleted {
            if let Err(error) = peer_item.metadata.validate() {
                results.push(WireCommitResult {
                    entity_id: peer_item.entity_id.clone(),
                    status: "error".to_string(),
                    main_rev,
                    item: None,
                    error: Some(error.to_string()),
                });
                continue;
            }
        }

        let current_main = main_items.get(&peer_item.entity_id);
        let main_state = current_main
            .map(ItemState::from_record)
            .unwrap_or_else(ItemState::absent);
        let peer_state = if peer_item.deleted {
            ItemState::absent()
        } else {
            ItemState {
                deleted: false,
                content_sha256: peer_item.content_sha256.as_str(),
            }
        };
        let peer_base = if peer_item.base_deleted {
            ItemState::absent()
        } else {
            ItemState {
                deleted: false,
                content_sha256: peer_item.base_sha256.as_str(),
            }
        };

        match decide_three_way(&main_state, &peer_state, &peer_base) {
            MergeDecision::Ack => {
                let rev = current_main.map(|item| item.main_rev).unwrap_or(main_rev);
                results.push(WireCommitResult {
                    entity_id: peer_item.entity_id.clone(),
                    status: "applied".to_string(),
                    main_rev: rev,
                    item: current_main.map(WireMainItem::from),
                    error: None,
                });
            }
            MergeDecision::PullFromMain | MergeDecision::MainWins => {
                // Main changed concurrently while peer was uploading; main still wins.
                results.push(WireCommitResult {
                    entity_id: peer_item.entity_id.clone(),
                    status: "main_wins".to_string(),
                    main_rev,
                    item: current_main.map(WireMainItem::from),
                    error: None,
                });
            }
            MergeDecision::PushToMain => {
                let apply_result = apply_item_mutation(
                    store,
                    cwd,
                    &peer_item.entity_id,
                    &peer_item.display_name,
                    &peer_item.metadata,
                    peer_item.deleted,
                    &snapshot,
                    &cache_dir,
                    None,
                );
                match apply_result {
                    Ok(mutation) => {
                        let existed = current_main.is_some_and(|item| !item.deleted);
                        let action = if peer_item.deleted {
                            "deleted"
                        } else if existed {
                            "updated"
                        } else {
                            "created"
                        };
                        main_rev += 1;
                        let record = SyncItemRecord {
                            entity_id: peer_item.entity_id.clone(),
                            kind: peer_item.kind,
                            logical_key: peer_item.logical_key.clone(),
                            display_name: peer_item.display_name.clone(),
                            metadata: peer_item.metadata.clone(),
                            content_sha256: if peer_item.deleted {
                                String::new()
                            } else {
                                peer_item.content_sha256.clone()
                            },
                            base_sha256: if peer_item.deleted {
                                String::new()
                            } else {
                                peer_item.content_sha256.clone()
                            },
                            main_rev,
                            deleted: peer_item.deleted,
                            base_deleted: peer_item.deleted,
                            updated_at: now,
                        };
                        main_items.insert(record.entity_id.clone(), record.clone());
                        updated_records.push(record.clone());
                        activities.push(SyncActivityRecord {
                            id: 0,
                            created_at: now,
                            direction: "pull".to_string(),
                            kind: peer_item.kind.as_str().to_string(),
                            entity_id: peer_item.entity_id.clone(),
                            display_name: peer_item.display_name.clone(),
                            action: action.to_string(),
                            detail: format!("from {}", request.peer_device_id),
                        });
                        mutations.push(mutation);
                        results.push(WireCommitResult {
                            entity_id: peer_item.entity_id.clone(),
                            status: "applied".to_string(),
                            main_rev,
                            item: Some(WireMainItem::from(&record)),
                            error: None,
                        });
                    }
                    Err(error) => {
                        results.push(WireCommitResult {
                            entity_id: peer_item.entity_id.clone(),
                            status: "error".to_string(),
                            main_rev,
                            item: None,
                            error: Some(format!("{error:#}")),
                        });
                    }
                }
            }
        }
    }

    if !updated_records.is_empty() {
        store.upsert_sync_items(&updated_records)?;
        store.update_peer_sync_revision(main_rev, Some(now))?;
        store.append_sync_activity(&activities)?;
    }

    Ok((
        WireCommitResponse { main_rev, results },
        mutations,
    ))
}

/// Apply a single item upsert or delete locally, optionally archiving the overwritten local
/// content to `conflict_backup_root` first.
#[allow(clippy::too_many_arguments)]
pub fn apply_item_mutation(
    store: &Store,
    cwd: &Path,
    entity_id: &str,
    display_name: &str,
    metadata: &SyncItemMetadata,
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    if !deleted {
        metadata.validate()?;
    }
    match metadata {
        SyncItemMetadata::Skill {
            target,
            folder,
            files,
        } => apply_skill_mutation(
            store,
            cwd,
            entity_id,
            display_name,
            target,
            folder,
            files,
            deleted,
            local_snapshot,
            blob_cache_dir,
            conflict_backup_root,
        ),
        SyncItemMetadata::Mcp {
            agent,
            source_key,
            entry_key,
            entry_selector,
            blob_sha256,
            ..
        } => apply_mcp_mutation(
            entity_id,
            agent,
            source_key,
            entry_key,
            entry_selector,
            blob_sha256,
            deleted,
            local_snapshot,
            blob_cache_dir,
            conflict_backup_root,
        ),
        SyncItemMetadata::Hook {
            agent,
            source_key,
            entry_key,
            blob_sha256,
            ..
        } => apply_hook_mutation(
            entity_id,
            agent,
            source_key,
            entry_key,
            blob_sha256,
            deleted,
            local_snapshot,
            blob_cache_dir,
            conflict_backup_root,
        ),
        SyncItemMetadata::Rule {
            agent,
            source_key,
            blob_sha256,
            ..
        } => apply_rule_mutation(
            entity_id,
            agent,
            source_key,
            blob_sha256,
            deleted,
            local_snapshot,
            blob_cache_dir,
            conflict_backup_root,
        ),
        SyncItemMetadata::Prompt {
            prompt_id,
            blob_sha256,
            ..
        } => apply_prompt_mutation(
            store,
            entity_id,
            prompt_id,
            blob_sha256,
            deleted,
            local_snapshot,
            blob_cache_dir,
            conflict_backup_root,
        ),
    }
}

pub fn test_remote_connection(remote_url: &str, token: &str) -> Result<WireStatusResponse> {
    let base_url = normalize_remote_url(remote_url)?;
    if token.trim().is_empty() {
        bail!("sync token is required");
    }
    let response = ureq::get(&format!("{base_url}/sync/v1/status"))
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .timeout(std::time::Duration::from_secs(5))
        .call()
        .map_err(format_ureq_error)?;
    let status: WireStatusResponse = decode_json_response(response, "sync main status")?;
    if status.protocol_version != PEER_SYNC_PROTOCOL_VERSION {
        bail!(
            "sync protocol version mismatch: local {}, main {}",
            PEER_SYNC_PROTOCOL_VERSION,
            status.protocol_version
        );
    }
    Ok(status)
}

/// Run one full peer-to-main sync cycle.
/// Returns `(applied_mutations, new_main_rev, main_device_id)`.
pub fn run_peer_sync_cycle(
    store: &Store,
    cwd: &Path,
    db_path: &Path,
) -> Result<(Vec<AppliedMutation>, u64, String)> {
    let config = store.peer_sync_config()?;
    if config.role != PeerSyncRole::Peer {
        bail!("this device is not configured as a sync peer");
    }
    let base_url = normalize_remote_url(&config.remote_url)?;
    let auth_header = format!("Bearer {}", config.sync_token.trim());
    let cache_dir = blob_cache_dir_for_db(db_path);
    let conflict_root = conflict_backup_dir_for_db(db_path);

    let (snapshot, _, _) = refresh_local_sync_items(store, cwd, &config)?;
    let peer_excluded = store.list_sync_exclusions()?;
    let mut local_items = store
        .list_sync_items()?
        .into_iter()
        .filter(|item| !peer_excluded.contains(&item.entity_id))
        .map(|item| (item.entity_id.clone(), item))
        .collect::<BTreeMap<_, _>>();

    let reconcile_req = WireReconcileRequest {
        peer_device_id: config.device_id.clone(),
        peer_last_rev: config.current_rev,
        categories: config.categories.clone(),
        excluded_ids: peer_excluded.iter().cloned().collect(),
        items: local_items.values().map(WirePeerItem::from).collect(),
    };

    let reconcile_body = serde_json::to_vec(&reconcile_req)?;
    let reconcile_resp: WireReconcileResponse = decode_json_response(
        ureq::post(&format!("{base_url}/sync/v1/reconcile"))
            .set("Authorization", &auth_header)
            .set("Content-Type", "application/json")
            .timeout(std::time::Duration::from_secs(30))
            .send_bytes(&reconcile_body)
            .map_err(format_ureq_error)?,
        "reconcile response from main",
    )?;

    let mut latest_rev = reconcile_resp.main_rev;
    let now = unix_now();
    let mut updated_records = Vec::new();
    let mut activities = Vec::new();
    let mut mutations = Vec::new();
    let mut push_items = Vec::new();
    let mut pull_items = Vec::<(WireMainItem, bool)>::new();

    for action in reconcile_resp.actions {
        match action {
            WireReconcileAction::Ack {
                entity_id,
                main_rev,
                content_sha256,
                deleted,
            } => {
                if let Some(mut item) = local_items.get(&entity_id).cloned() {
                    item.base_sha256 = content_sha256;
                    item.base_deleted = deleted;
                    item.main_rev = main_rev;
                    local_items.insert(entity_id, item.clone());
                    updated_records.push(item);
                }
            }
            WireReconcileAction::PullFromMain { item } => {
                pull_items.push((item, false));
            }
            WireReconcileAction::MainWins { item } => {
                pull_items.push((item, true));
            }
            WireReconcileAction::PushToMain {
                entity_id,
                missing_blobs,
            } => {
                for sha in missing_blobs {
                    let raw = read_blob_from_snapshot_or_cache(&snapshot, &cache_dir, &sha)?
                        .with_context(|| format!("missing local blob {sha} for {entity_id}"))?;
                    let compressed = compress_blob(&raw)?;
                    ureq::put(&format!("{base_url}/sync/v1/blobs/{sha}"))
                        .set("Authorization", &auth_header)
                        .set("Content-Type", "application/octet-stream")
                        .timeout(std::time::Duration::from_secs(60))
                        .send_bytes(&compressed)
                        .map_err(format_ureq_error)?;
                }
                if let Some(item) = local_items.get(&entity_id) {
                    push_items.push(WirePeerItem::from(item));
                }
            }
        }
    }

    // Commit pushed items to main.
    if !push_items.is_empty() {
        let commit_req = WireCommitRequest {
            peer_device_id: config.device_id.clone(),
            items: push_items,
        };
        let commit_body = serde_json::to_vec(&commit_req)?;
        let commit_resp: WireCommitResponse = decode_json_response(
            ureq::post(&format!("{base_url}/sync/v1/commit"))
                .set("Authorization", &auth_header)
                .set("Content-Type", "application/json")
                .timeout(std::time::Duration::from_secs(60))
                .send_bytes(&commit_body)
                .map_err(format_ureq_error)?,
            "commit response from main",
        )?;
        latest_rev = latest_rev.max(commit_resp.main_rev);
        for result in commit_resp.results {
            match result.status.as_str() {
                "applied" => {
                    if let Some(mut item) = local_items.get(&result.entity_id).cloned() {
                        let action = if item.deleted {
                            "deleted"
                        } else if item.base_deleted {
                            "created"
                        } else {
                            "updated"
                        };
                        item.base_sha256 = item.content_sha256.clone();
                        item.base_deleted = item.deleted;
                        item.main_rev = result.main_rev;
                        local_items.insert(item.entity_id.clone(), item.clone());
                        updated_records.push(item.clone());
                        activities.push(SyncActivityRecord {
                            id: 0,
                            created_at: now,
                            direction: "push".to_string(),
                            kind: item.kind.as_str().to_string(),
                            entity_id: item.entity_id,
                            display_name: item.display_name,
                            action: action.to_string(),
                            detail: "to main".to_string(),
                        });
                    }
                }
                "main_wins" => {
                    if let Some(main_item) = result.item {
                        pull_items.push((main_item, true));
                    }
                }
                _ => {
                    if let Some(error) = result.error {
                        crate::logging::global().warn(
                            "peer sync commit rejected item",
                            serde_json::json!({
                                "entityId": result.entity_id,
                                "error": error,
                            }),
                        );
                    }
                }
            }
        }
    }

    // Pull required blobs for incoming main items before mutating local disk.
    let mut blobs_to_fetch = BTreeSet::new();
    for (item, _) in &pull_items {
        if item.deleted {
            continue;
        }
        for (sha, _) in item.metadata.required_blobs() {
            if !has_blob(&snapshot, &cache_dir, &sha) {
                blobs_to_fetch.insert(sha);
            }
        }
    }
    for sha in blobs_to_fetch {
        let response = ureq::get(&format!("{base_url}/sync/v1/blobs/{sha}"))
            .set("Authorization", &auth_header)
            .timeout(std::time::Duration::from_secs(60))
            .call()
            .map_err(format_ureq_error)?;
        let mut compressed = Vec::new();
        response
            .into_reader()
            .take(MAX_BLOB_BYTES + 1024)
            .read_to_end(&mut compressed)
            .context("failed to read sync blob from main")?;
        let raw = decompress_and_verify_blob(&compressed, &sha)?;
        write_cached_blob(&cache_dir, &sha, &raw)?;
    }

    // Apply all incoming items from main (isolate per-item errors so one
    // rejected local path such as a symlink never blocks all other items).
    for (main_item, is_conflict) in pull_items {
        let backup_root = is_conflict.then_some(conflict_root.as_path());
        let mutation = match apply_item_mutation(
            store,
            cwd,
            &main_item.entity_id,
            &main_item.display_name,
            &main_item.metadata,
            main_item.deleted,
            &snapshot,
            &cache_dir,
            backup_root,
        ) {
            Ok(mutation) => mutation,
            Err(error) => {
                crate::logging::global().warn(
                    "peer sync pull skipped item",
                    serde_json::json!({
                        "entityId": main_item.entity_id,
                        "displayName": main_item.display_name,
                        "error": format!("{error:#}"),
                    }),
                );
                activities.push(SyncActivityRecord {
                    id: 0,
                    created_at: now,
                    direction: "pull".to_string(),
                    kind: main_item.kind.as_str().to_string(),
                    entity_id: main_item.entity_id,
                    display_name: main_item.display_name,
                    action: "skipped".to_string(),
                    detail: format!("{error:#}"),
                });
                continue;
            }
        };
        let existed = local_items
            .get(&main_item.entity_id)
            .is_some_and(|item| !item.deleted);
        let action = if is_conflict {
            "overwritten_by_main"
        } else if main_item.deleted {
            "deleted"
        } else if existed {
            "updated"
        } else {
            "created"
        };
        let record = SyncItemRecord {
            entity_id: main_item.entity_id.clone(),
            kind: main_item.kind,
            logical_key: main_item.logical_key,
            display_name: main_item.display_name.clone(),
            metadata: main_item.metadata,
            content_sha256: if main_item.deleted {
                String::new()
            } else {
                main_item.content_sha256.clone()
            },
            base_sha256: if main_item.deleted {
                String::new()
            } else {
                main_item.content_sha256
            },
            main_rev: main_item.main_rev,
            deleted: main_item.deleted,
            base_deleted: main_item.deleted,
            updated_at: now,
        };
        local_items.insert(record.entity_id.clone(), record.clone());
        updated_records.push(record);
        activities.push(SyncActivityRecord {
            id: 0,
            created_at: now,
            direction: if is_conflict { "conflict" } else { "pull" }.to_string(),
            kind: main_item.kind.as_str().to_string(),
            entity_id: main_item.entity_id,
            display_name: main_item.display_name,
            action: action.to_string(),
            detail: if is_conflict {
                "main won conflict (local copy archived)".to_string()
            } else {
                "from main".to_string()
            },
        });
        mutations.push(mutation);
    }

    if !updated_records.is_empty() {
        store.upsert_sync_items(&updated_records)?;
    }
    if !activities.is_empty() {
        store.append_sync_activity(&activities)?;
    }
    store.update_peer_sync_revision(latest_rev, Some(now))?;
    prune_stale_blob_cache(&cache_dir, 3600);

    Ok((mutations, latest_rev, reconcile_resp.main_device_id))
}

pub fn poll_main_events(
    remote_url: &str,
    token: &str,
    after_rev: u64,
    wait_ms: u64,
) -> Result<WireEventsResponse> {
    let base_url = normalize_remote_url(remote_url)?;
    let url = format!("{base_url}/sync/v1/events?after_rev={after_rev}&wait_ms={wait_ms}");
    let timeout = std::time::Duration::from_millis(wait_ms.saturating_add(10_000));
    let response = ureq::get(&url)
        .set("Authorization", &format!("Bearer {}", token.trim()))
        .timeout(timeout)
        .call()
        .map_err(format_ureq_error)?;
    decode_json_response(response, "events response from main")
}

// ---------------------------------------------------------------------------
// Local asset scanners
// ---------------------------------------------------------------------------

fn global_skill_targets(cwd: &Path) -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();
    let mut seen_roots = BTreeSet::new();

    if let Ok(shared_target) = "shared".parse::<SkillTarget>() {
        if let Ok(root) =
            crate::skill_targets::skill_target_root(cwd, &shared_target, SkillInstallScope::Global)
        {
            let canonical = root.canonicalize().unwrap_or(root);
            if seen_roots.insert(canonical.clone()) {
                roots.push(("shared".to_string(), canonical));
            }
        }
    }

    for target in crate::skill_targets::listed_targets() {
        if !target.supports_global() {
            continue;
        }
        let Ok(parsed) = target.id.parse::<SkillTarget>() else {
            continue;
        };
        let Ok(root) =
            crate::skill_targets::skill_target_root(cwd, &parsed, SkillInstallScope::Global)
        else {
            continue;
        };
        let canonical = root.canonicalize().unwrap_or(root);
        if seen_roots.insert(canonical.clone()) {
            roots.push((target.id.to_string(), canonical));
        }
    }
    roots
}

fn scan_local_skills(cwd: &Path, snapshot: &mut LocalAssetSnapshot) -> Result<()> {
    let scan = crate::skills::scan_skills(cwd)?;
    let target_roots = global_skill_targets(cwd);
    let mut seen_canonical = BTreeSet::new();

    for skill in scan.skills {
        if skill.is_system {
            continue;
        }
        for skill_path in skill.paths.iter().filter(|p| p.scope == "global") {
            let Ok(canonical) = skill_path.path.canonicalize() else {
                continue;
            };
            if !seen_canonical.insert(canonical.clone()) {
                continue;
            }
            if !canonical.join("SKILL.md").is_file() || is_inside_git_worktree(&canonical) {
                continue;
            }
            let Some(parent) = canonical.parent() else {
                continue;
            };
            let Some(folder) = canonical
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
            else {
                continue;
            };
            if validate_single_folder_name(&folder).is_err() {
                continue;
            }
            let Some((target_id, _)) = target_roots
                .iter()
                .find(|(_, root)| root.as_path() == parent)
            else {
                continue;
            };
            let Ok((files, file_blobs)) = collect_skill_files(&canonical) else {
                continue;
            };
            let logical_key = format!("{target_id}/{folder}");
            let entity_id = format!("skill:{logical_key}");
            let content_sha256 = sha256_hex(&serde_json::to_vec(&files)?);
            for (sha, path) in file_blobs {
                snapshot.blobs.insert(sha, BlobSource::File(path));
            }
            snapshot.items.insert(
                entity_id.clone(),
                ScannedSyncItem {
                    entity_id,
                    kind: SyncItemKind::Skill,
                    logical_key,
                    display_name: skill.name.clone(),
                    metadata: SyncItemMetadata::Skill {
                        target: target_id.clone(),
                        folder,
                        files,
                    },
                    content_sha256,
                },
            );
        }
    }
    Ok(())
}

fn collect_skill_files(skill_root: &Path) -> Result<(Vec<SyncSkillFile>, Vec<(String, PathBuf)>)> {
    let mut files = Vec::new();
    let mut blobs = Vec::new();
    let mut total_bytes = 0u64;
    let walker = WalkDir::new(skill_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry
                .path()
                .strip_prefix(skill_root)
                .map(|relative| !should_skip_skill_path(relative))
                .unwrap_or(false)
        });
    for entry in walker {
        let entry = entry?;
        if entry.depth() == 0 {
            continue;
        }
        if entry.file_type().is_symlink() {
            bail!("skill contains unsupported symlink");
        }
        if entry.file_type().is_dir() {
            continue;
        }
        let relative = entry.path().strip_prefix(skill_root)?;
        let bytes = fs::read(entry.path())?;
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        if total_bytes > MAX_SKILL_BYTES || files.len() >= MAX_SKILL_FILES {
            bail!("skill exceeds sync size or file count limit");
        }
        let sha256 = sha256_hex(&bytes);
        files.push(SyncSkillFile {
            path: path_to_manifest(relative)?,
            sha256: sha256.clone(),
            size: bytes.len() as u64,
        });
        blobs.push((sha256, entry.path().to_path_buf()));
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    if files.is_empty() {
        bail!("skill has no files");
    }
    Ok((files, blobs))
}

fn scan_local_mcp(cwd: &Path, snapshot: &mut LocalAssetSnapshot) -> Result<()> {
    let scan = crate::mcp::scan_mcp(cwd)?;
    for server in scan
        .servers
        .into_iter()
        .filter(|s| s.scope == "global" && s.read_only_reason.is_none())
    {
        let provider = crate::providers::agent_provider(server.agent);
        let Some(source_key) = provider.backup_global_source_key(&server.path) else {
            continue;
        };
        let Ok(entry) =
            provider.backup_mcp_entry(&server.path, &server.server_path, &server.name)
        else {
            continue;
        };
        let mut bytes = serde_json::to_vec_pretty(&entry)?;
        bytes.push(b'\n');
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let selector_json = serde_json::to_string(&server.server_path)?;
        let logical_key = format!(
            "{}:{source_key}:{selector_json}:{}",
            server.agent.label(),
            server.name
        );
        let entity_id = format!("mcp:{}", &sha256_hex(logical_key.as_bytes())[..16]);
        snapshot.blobs.insert(sha256.clone(), BlobSource::Bytes(bytes));
        snapshot.items.insert(
            entity_id.clone(),
            ScannedSyncItem {
                entity_id,
                kind: SyncItemKind::Mcp,
                logical_key,
                display_name: format!("{} ({})", server.name, server.agent.label()),
                metadata: SyncItemMetadata::Mcp {
                    agent: server.agent.label().to_string(),
                    source_key,
                    entry_key: server.name,
                    entry_selector: server.server_path,
                    blob_sha256: sha256.clone(),
                    size,
                },
                content_sha256: sha256,
            },
        );
    }
    Ok(())
}

fn scan_local_hooks(cwd: &Path, snapshot: &mut LocalAssetSnapshot) -> Result<()> {
    let scan = crate::hooks::scan_hooks(cwd)?;
    for hook in scan.hooks.into_iter().filter(|h| {
        crate::providers::agent_provider(h.agent).is_global_hook_path(&h.path)
            && h.read_only_reason.is_none()
    }) {
        let provider = crate::providers::agent_provider(hook.agent);
        let Some(source_key) = provider.backup_global_source_key(&hook.path) else {
            continue;
        };
        let entry_key = crate::hooks::hook_source_match_key(&hook);
        let Ok(identity) = crate::hooks::hook_source_match_from_key(&entry_key) else {
            continue;
        };
        let Ok(entry) = provider.backup_hook_entry(&hook.path, &identity) else {
            continue;
        };
        let mut bytes = serde_json::to_vec_pretty(&entry)?;
        bytes.push(b'\n');
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let logical_key = format!("{}:{source_key}:{entry_key}", hook.agent.label());
        let entity_id = format!("hook:{}", &sha256_hex(logical_key.as_bytes())[..16]);
        let display_name = hook
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| format!("{} ({})", hook.event, hook.agent.label()));
        snapshot.blobs.insert(sha256.clone(), BlobSource::Bytes(bytes));
        snapshot.items.insert(
            entity_id.clone(),
            ScannedSyncItem {
                entity_id,
                kind: SyncItemKind::Hook,
                logical_key,
                display_name,
                metadata: SyncItemMetadata::Hook {
                    agent: hook.agent.label().to_string(),
                    source_key,
                    entry_key,
                    blob_sha256: sha256.clone(),
                    size,
                },
                content_sha256: sha256,
            },
        );
    }
    Ok(())
}

fn scan_local_rules(cwd: &Path, snapshot: &mut LocalAssetSnapshot) -> Result<()> {
    let scan = crate::rules::scan_rules(cwd)?;
    let mut rule_sources = BTreeMap::new();
    for source in scan
        .rules
        .into_iter()
        .flat_map(|rule| rule.sources)
        .filter(|source| source.scope == "global")
    {
        rule_sources
            .entry(source.path)
            .and_modify(|agent: &mut crate::skills::AgentKind| *agent = (*agent).min(source.agent))
            .or_insert(source.agent);
    }

    for (path, agent) in rule_sources {
        let provider = crate::providers::agent_provider(agent);
        let Some(source_key) = provider.backup_global_source_key(&path) else {
            continue;
        };
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let logical_key = format!("{}:{source_key}", agent.label());
        let entity_id = format!("rule:{}", &sha256_hex(logical_key.as_bytes())[..16]);
        let label = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("rule")
            .to_string();
        snapshot.blobs.insert(sha256.clone(), BlobSource::File(path));
        snapshot.items.insert(
            entity_id.clone(),
            ScannedSyncItem {
                entity_id,
                kind: SyncItemKind::Rule,
                logical_key,
                display_name: format!("{label} ({})", agent.label()),
                metadata: SyncItemMetadata::Rule {
                    agent: agent.label().to_string(),
                    source_key,
                    blob_sha256: sha256.clone(),
                    size,
                },
                content_sha256: sha256,
            },
        );
    }
    Ok(())
}

fn scan_local_prompts(store: &Store, snapshot: &mut LocalAssetSnapshot) -> Result<()> {
    for prompt in store.list_prompts()? {
        let payload = SyncPromptPayload {
            id: prompt.id.clone(),
            title: prompt.title.clone(),
            tags: prompt.tags,
            body: prompt.body,
        };
        let mut bytes = serde_json::to_vec_pretty(&payload)?;
        bytes.push(b'\n');
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let entity_id = format!("prompt:{}", prompt.id);
        snapshot.blobs.insert(sha256.clone(), BlobSource::Bytes(bytes));
        snapshot.items.insert(
            entity_id.clone(),
            ScannedSyncItem {
                entity_id,
                kind: SyncItemKind::Prompt,
                logical_key: prompt.id.clone(),
                display_name: prompt.title,
                metadata: SyncItemMetadata::Prompt {
                    prompt_id: prompt.id,
                    blob_sha256: sha256.clone(),
                    size,
                },
                content_sha256: sha256,
            },
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Item mutation appliers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn apply_skill_mutation(
    store: &Store,
    cwd: &Path,
    entity_id: &str,
    display_name: &str,
    target: &str,
    folder: &str,
    files: &[SyncSkillFile],
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    validate_single_folder_name(folder)?;
    let parsed_target: SkillTarget = target.parse()?;
    let target_root =
        crate::skill_targets::skill_target_root(cwd, &parsed_target, SkillInstallScope::Global)?;
    let destination = target_root.join(folder);
    let _guard = crate::coordination::acquire_file_resources(&[
        target_root.clone(),
        destination.clone(),
    ])?;

    if let Some(backup_root) = conflict_backup_root {
        if destination.exists() {
            let backup_dest = conflict_destination(backup_root, entity_id);
            let _ = copy_tree_best_effort(&destination, &backup_dest);
        }
    }

    if deleted {
        if let Ok(metadata) = fs::symlink_metadata(&destination) {
            if !metadata.file_type().is_symlink() && metadata.is_dir() {
                fs::remove_dir_all(&destination).with_context(|| {
                    format!("failed to remove synced skill {}", destination.display())
                })?;
            }
        }
        let _ = store.delete_skill_source_for_workspace(cwd, &destination);
        return Ok(AppliedMutation {
            kind: SyncItemKind::Skill,
            mutated_paths: vec![destination],
        });
    }

    fs::create_dir_all(&target_root)?;
    let staging = target_root.join(format!(
        ".tendi-sync-staging-{}-{}",
        std::process::id(),
        RANDOM_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging)?;

    let write_res = (|| -> Result<()> {
        for file in files {
            let relative = safe_relative_path(&file.path)?;
            let raw = read_blob_from_snapshot_or_cache(local_snapshot, blob_cache_dir, &file.sha256)?
                .with_context(|| format!("missing blob {} for skill {display_name}", file.sha256))?;
            if raw.len() as u64 != file.size || sha256_hex(&raw) != file.sha256 {
                bail!("integrity mismatch for skill file {}", file.path);
            }
            let out_path = staging.join(relative);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&out_path, raw)?;
        }
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    if let Ok(metadata) = fs::symlink_metadata(&destination) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            let _ = fs::remove_dir_all(&staging);
            bail!(
                "refusing to replace non-directory or symlink at {}",
                destination.display()
            );
        }
        fs::remove_dir_all(&destination)?;
    }
    fs::rename(&staging, &destination)?;

    // Ensure a skill source record exists without clobbering an existing marketplace/git source.
    let existing = store.skill_source_record_for_workspace(cwd, &destination)?;
    if existing.is_none() {
        let record = SkillSourceRecord {
            skill_name: display_name.to_string(),
            skill_path: destination.clone(),
            source_kind: "local".to_string(),
            source: None,
            source_ref: None,
            source_version: None,
            source_relative_path: None,
            update_status: "local".to_string(),
            origin: "tendi-peer-sync".to_string(),
        };
        let _ = store.upsert_skill_source_records_for_workspace(cwd, &[record]);
    }

    Ok(AppliedMutation {
        kind: SyncItemKind::Skill,
        mutated_paths: vec![destination],
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_mcp_mutation(
    entity_id: &str,
    agent_str: &str,
    source_key: &str,
    entry_key: &str,
    entry_selector: &[String],
    blob_sha256: &str,
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    let agent = crate::providers::parse_agent(agent_str)?;
    let provider = crate::providers::agent_provider(agent);
    let target = provider
        .restore_global_source_path(source_key)
        .with_context(|| format!("invalid global MCP target `{source_key}` for {agent_str}"))?;
    let _guard = crate::coordination::acquire_file_resources(std::slice::from_ref(&target))?;

    if let Some(backup_root) = conflict_backup_root {
        if let Ok(existing) = provider.backup_mcp_entry(&target, entry_selector, entry_key) {
            let backup_file = conflict_destination(backup_root, entity_id).join("entry.json");
            if let Some(parent) = backup_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec_pretty(&existing) {
                let _ = fs::write(backup_file, bytes);
            }
        }
    }

    if deleted {
        if target.is_file() {
            match provider.remove_mcp_entry(&target, entry_selector, entry_key) {
                Ok(content) => crate::fsutil::atomic_write(&target, &content)?,
                Err(error)
                    if error
                        .downcast_ref::<crate::providers::MissingSyncEntry>()
                        .is_some() => {}
                Err(error) => return Err(error),
            }
        }
    } else {
        let raw = read_blob_from_snapshot_or_cache(local_snapshot, blob_cache_dir, blob_sha256)?
            .with_context(|| format!("missing MCP blob {blob_sha256}"))?;
        let entry: serde_json::Value = serde_json::from_slice(&raw)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let merged = provider.restore_mcp_entry(&target, entry_selector, entry_key, &entry)?;
        crate::fsutil::atomic_write(&target, &merged)?;
    }

    Ok(AppliedMutation {
        kind: SyncItemKind::Mcp,
        mutated_paths: vec![target],
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_hook_mutation(
    entity_id: &str,
    agent_str: &str,
    source_key: &str,
    entry_key: &str,
    blob_sha256: &str,
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    let agent = crate::providers::parse_agent(agent_str)?;
    let provider = crate::providers::agent_provider(agent);
    let target = provider
        .restore_global_source_path(source_key)
        .with_context(|| format!("invalid global hook target `{source_key}` for {agent_str}"))?;
    let identity = crate::hooks::hook_source_match_from_key(entry_key)?;
    let _guard = crate::coordination::acquire_file_resources(std::slice::from_ref(&target))?;

    if let Some(backup_root) = conflict_backup_root {
        if let Ok(existing) = provider.backup_hook_entry(&target, &identity) {
            let backup_file = conflict_destination(backup_root, entity_id).join("entry.json");
            if let Some(parent) = backup_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec_pretty(&existing) {
                let _ = fs::write(backup_file, bytes);
            }
        }
    }

    if deleted {
        if target.is_file() {
            if provider.backup_hook_entry(&target, &identity).is_ok() {
                let current_source = fs::read_to_string(&target)?;
                let updated = provider.delete_hooks(
                    &[crate::hooks::HookDeleteRequest {
                        agent,
                        path: target.clone(),
                        expected_trust_hash: String::new(),
                        event: identity.event,
                        name: identity.name,
                        matcher: identity.matcher,
                        hook_type: identity.hook_type,
                        command: identity.command,
                        url: identity.url,
                        prompt: identity.prompt,
                        filter: identity.filter,
                        status_message: identity.status_message,
                    }],
                    &current_source,
                )?;
                crate::fsutil::atomic_write(&target, &updated)?;
            }
        }
    } else {
        let raw = read_blob_from_snapshot_or_cache(local_snapshot, blob_cache_dir, blob_sha256)?
            .with_context(|| format!("missing hook blob {blob_sha256}"))?;
        let entry: serde_json::Value = serde_json::from_slice(&raw)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let merged = provider.restore_hook_entry(&target, &identity, &entry)?;
        crate::fsutil::atomic_write(&target, &merged)?;
    }

    Ok(AppliedMutation {
        kind: SyncItemKind::Hook,
        mutated_paths: vec![target],
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_rule_mutation(
    entity_id: &str,
    agent_str: &str,
    source_key: &str,
    blob_sha256: &str,
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    let agent = crate::providers::parse_agent(agent_str)?;
    let provider = crate::providers::agent_provider(agent);
    let target = provider
        .restore_global_source_path(source_key)
        .with_context(|| format!("invalid global rule target `{source_key}` for {agent_str}"))?;
    let _guard = crate::coordination::acquire_file_resources(std::slice::from_ref(&target))?;

    if let Some(backup_root) = conflict_backup_root {
        if target.is_file() {
            let backup_file = conflict_destination(backup_root, entity_id).join(
                target
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("rule"),
            );
            if let Some(parent) = backup_file.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = fs::copy(&target, backup_file);
        }
    }

    if deleted {
        if target.is_file() {
            fs::remove_file(&target)?;
        }
    } else {
        let raw = read_blob_from_snapshot_or_cache(local_snapshot, blob_cache_dir, blob_sha256)?
            .with_context(|| format!("missing rule blob {blob_sha256}"))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write_bytes(&target, &raw)?;
    }

    Ok(AppliedMutation {
        kind: SyncItemKind::Rule,
        mutated_paths: vec![target],
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_prompt_mutation(
    store: &Store,
    entity_id: &str,
    prompt_id: &str,
    blob_sha256: &str,
    deleted: bool,
    local_snapshot: &LocalAssetSnapshot,
    blob_cache_dir: &Path,
    conflict_backup_root: Option<&Path>,
) -> Result<AppliedMutation> {
    if let Some(backup_root) = conflict_backup_root {
        if let Ok(prompts) = store.list_prompts() {
            if let Some(existing) = prompts.into_iter().find(|p| p.id == prompt_id) {
                let backup_file = conflict_destination(backup_root, entity_id).join("prompt.json");
                if let Some(parent) = backup_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Ok(bytes) = serde_json::to_vec_pretty(&existing) {
                    let _ = fs::write(backup_file, bytes);
                }
            }
        }
    }

    if deleted {
        store.delete_prompts(&[prompt_id.to_string()])?;
    } else {
        let raw = read_blob_from_snapshot_or_cache(local_snapshot, blob_cache_dir, blob_sha256)?
            .with_context(|| format!("missing prompt blob {blob_sha256}"))?;
        let payload: SyncPromptPayload = serde_json::from_slice(&raw)?;
        store.save_prompt(PromptWrite {
            id: Some(payload.id),
            title: payload.title,
            tags: payload.tags,
            body: payload.body,
        })?;
    }

    Ok(AppliedMutation {
        kind: SyncItemKind::Prompt,
        mutated_paths: Vec::new(),
    })
}

// ---------------------------------------------------------------------------
// Low-level helpers
// ---------------------------------------------------------------------------

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub fn sha256_hex(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

fn validate_sha256(value: &str) -> Result<()> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("invalid sha256 `{value}`");
    }
    Ok(())
}

fn validate_single_folder_name(value: &str) -> Result<()> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || matches!(trimmed, "." | "..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        bail!("invalid folder name `{value}`");
    }
    Ok(())
}

fn safe_relative_path(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!("sync path must be relative and contained: `{value}`");
    }
    Ok(path.to_path_buf())
}

fn path_to_manifest(path: &Path) -> Result<String> {
    let path = safe_relative_path(path.to_str().context("sync paths must be valid UTF-8")?)?;
    Ok(path.to_string_lossy().replace('\\', "/"))
}

fn should_skip_skill_path(path: &Path) -> bool {
    path.components().any(|component| {
        let Component::Normal(name) = component else {
            return false;
        };
        matches!(
            name.to_str(),
            Some(".git" | ".DS_Store" | "node_modules" | ".cache" | "__pycache__" | "tmp" | "temp")
        )
    })
}

fn is_inside_git_worktree(path: &Path) -> bool {
    crate::git::local_repository_snapshot(path, crate::git::never_cancelled())
        .map(|snapshot| snapshot.repo_root.is_some())
        .unwrap_or(false)
}

fn conflict_destination(backup_root: &Path, entity_id: &str) -> PathBuf {
    let sanitized = entity_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    backup_root.join(format!("{}-{sanitized}", unix_now()))
}

fn copy_tree_best_effort(source: &Path, destination: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        fs::create_dir_all(destination)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree_best_effort(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, destination)?;
    }
    Ok(())
}

fn random_hex_bytes(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    let filled = fs::File::open("/dev/urandom")
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut bytes))
        .is_ok();
    if !filled {
        let mut hasher = Sha256::new();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = RANDOM_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        hasher.update(nanos.to_le_bytes());
        hasher.update(std::process::id().to_le_bytes());
        hasher.update(seq.to_le_bytes());
        let digest = hasher.finalize();
        for (index, slot) in bytes.iter_mut().enumerate() {
            *slot = digest[index % digest.len()];
        }
    }
    let mut hex = String::with_capacity(len * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn decode_json_response<T: serde::de::DeserializeOwned>(
    response: ureq::Response,
    label: &str,
) -> Result<T> {
    let body = response
        .into_string()
        .with_context(|| format!("failed to read {label}"))?;
    serde_json::from_str(&body).with_context(|| format!("invalid {label}"))
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sync-file");
    let temp = parent.join(format!(
        ".{name}.tendi-sync-tmp-{}-{}",
        std::process::id(),
        RANDOM_FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&temp, bytes)
        .with_context(|| format!("failed to write temporary file {}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error).with_context(|| format!("failed to replace {}", path.display()));
    }
    Ok(())
}

fn format_ureq_error(error: ureq::Error) -> anyhow::Error {
    match error {
        ureq::Error::Status(code, response) => {
            let body = response.into_string().unwrap_or_default();
            let detail = body.trim();
            if detail.is_empty() {
                anyhow::anyhow!("sync main returned HTTP {code}")
            } else {
                anyhow::anyhow!("sync main returned HTTP {code}: {detail}")
            }
        }
        ureq::Error::Transport(transport) => {
            anyhow::anyhow!("could not reach sync main: {transport}")
        }
    }
}

#[cfg(test)]
#[path = "peer_sync_tests.rs"]
mod tests;
