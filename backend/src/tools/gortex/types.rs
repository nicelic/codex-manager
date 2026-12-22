use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexStatusResponse {
    pub path: String,
    pub managed_root: String,
    pub managed_root_exists: bool,
    pub version: String,
    pub installed: bool,
    pub managed_installed: bool,
    pub installing: bool,
    pub running: bool,
    #[serde(default)]
    pub starting: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_phase: Option<String>,
    pub any_process_running: bool,
    pub unmanaged_process_running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_id: Option<u32>,
    pub activation_state: String,

    pub codex_available: bool,
    pub codex_configured: bool,
    pub codex_complete: bool,
    #[serde(default)]
    pub codex_enabled: bool,
    pub claude_available: bool,
    pub claude_configured: bool,
    pub claude_complete: bool,
    #[serde(default)]
    pub claude_enabled: bool,
    pub cursor_available: bool,
    pub cursor_configured: bool,
    pub cursor_complete: bool,
    #[serde(default)]
    pub cursor_enabled: bool,
    pub copilot_available: bool,
    pub copilot_configured: bool,
    pub copilot_complete: bool,
    #[serde(default)]
    pub copilot_enabled: bool,
    pub opencode_available: bool,
    pub opencode_configured: bool,
    pub opencode_complete: bool,
    #[serde(default)]
    pub opencode_enabled: bool,
    pub antigravity_available: bool,
    pub antigravity_configured: bool,
    pub antigravity_complete: bool,
    #[serde(default)]
    pub antigravity_enabled: bool,
    pub gemini_available: bool,
    pub gemini_configured: bool,
    pub gemini_complete: bool,
    #[serde(default)]
    pub gemini_enabled: bool,

    pub codex_prompt: bool,
    pub codex_prompt_complete: bool,
    pub claude_prompt: bool,
    pub claude_prompt_complete: bool,
    pub cursor_prompt: bool,
    pub cursor_prompt_complete: bool,
    pub copilot_prompt: bool,
    pub copilot_prompt_complete: bool,
    pub opencode_prompt: bool,
    pub opencode_prompt_complete: bool,
    pub antigravity_prompt: bool,
    pub antigravity_prompt_complete: bool,
    pub gemini_prompt: bool,
    pub gemini_prompt_complete: bool,

    pub codex_hook: bool,
    pub codex_hook_complete: bool,
    pub claude_hook: bool,
    pub claude_hook_complete: bool,
    pub copilot_hook: bool,
    pub copilot_hook_complete: bool,
    pub opencode_hook: bool,
    pub opencode_hook_complete: bool,
    pub antigravity_hook: bool,
    pub antigravity_hook_complete: bool,
    pub gemini_hook: bool,
    pub gemini_hook_complete: bool,

    pub user_path: bool,
    pub system_path: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_trust_status: Option<String>,
    pub codex_trust_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_trust_notice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_trust_steps: Option<Vec<String>>,

    pub tracked_projects: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tracked_details: Option<Vec<GortexProjectInfo>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daemon_health: Option<String>,
    pub project_mcp_enabled: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub patrol_active: bool,
    #[serde(default)]
    pub enabled_platform_count: usize,
    #[serde(default)]
    pub enabled_project_count: usize,
    #[serde(default)]
    pub has_mcp_artifacts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_mcp_projects: Option<Vec<String>>,
    #[serde(default)]
    pub project_prompt_ready_count: usize,
    #[serde(default)]
    pub project_prompt_total_count: usize,
    #[serde(default)]
    pub gortex_dir_ready_count: usize,
    #[serde(default)]
    pub prompt_doc_switches: Vec<GortexPromptDocOption>,
    #[serde(default)]
    pub prompt_language: String,
    #[serde(default)]
    pub legacy_global_prompt_present: bool,
    pub default_project: String,
    pub integration_present: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_task: Option<GortexActiveTask>,
    #[serde(default)]
    pub pending_tasks: Vec<GortexPendingTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_notice: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub takeover_state: Option<String>,
    #[serde(default)]
    pub mcp_client_count: usize,
    #[serde(default)]
    pub gortex_process_count: usize,
    #[serde(default)]
    pub background_busy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexProjectInfo {
    pub path: String,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<usize>,
    #[serde(default)]
    pub is_external: bool,
    #[serde(default)]
    pub tracked: bool,
    #[serde(default)]
    pub in_config: bool,
    #[serde(default)]
    pub in_daemon: bool,
    #[serde(default)]
    pub project_dir_exists: bool,
    #[serde(default)]
    pub gortex_dir_exists: bool,
    #[serde(default)]
    pub prompt_configured: bool,
    #[serde(default)]
    pub prompt_complete: bool,
    #[serde(default)]
    pub prompt_file_count: usize,
    #[serde(default)]
    pub project_mcp_enabled: bool,
    #[serde(default)]
    pub project_mcp_configured: bool,
    #[serde(default)]
    pub project_mcp_complete: bool,
    #[serde(default)]
    pub project_mcp_agents: Vec<String>,
    #[serde(default)]
    pub rebuilding: bool,
    #[serde(default)]
    pub background_busy: bool,
    #[serde(default)]
    pub failed_files: usize,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub index_health_error: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GortexDaemonStatusJsonResponse {
    pub version: Option<String>,
    pub pid: Option<u32>,
    pub ready: Option<bool>,
    #[serde(default)]
    pub enrichment_complete: Option<bool>,
    #[serde(default)]
    pub warmup_incomplete: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub warmup_incomplete_reason: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tracked_repos: Vec<GortexDaemonTrackedRepo>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub work_outstanding: Vec<GortexWorkOutstandingEntry>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub repository_lanes: Vec<GortexRepositoryLaneEntry>,
    #[serde(default)]
    pub build_lane: Option<GortexBuildLaneEntry>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexWorkOutstandingEntry {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub prefix: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub kind: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub phase: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub passes: Vec<String>,
    #[serde(default)]
    pub recovery_stopped: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepositoryLaneBatch {
    #[serde(default)]
    pub requests: usize,
    #[serde(default)]
    pub paths: usize,
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepositoryLaneHolder {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub kind: String,
    #[serde(default)]
    pub batch: Option<GortexRepositoryLaneBatch>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepositoryLaneEntry {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub repo: String,
    #[serde(default)]
    pub holder: Option<GortexRepositoryLaneHolder>,
    #[serde(default)]
    pub batch_admission_waiting: usize,
    #[serde(default)]
    pub lane_waiting: usize,
    #[serde(default)]
    pub reconcile_queued: usize,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexBuildLaneEntry {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub interactive_queued: usize,
    #[serde(default)]
    pub background_queued: usize,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GortexDaemonTrackedRepo {
    pub path: String,
    pub name: Option<String>,
    pub prefix: Option<String>,
    #[serde(default)]
    pub files: usize,
    #[serde(default)]
    pub nodes: usize,
    #[serde(default)]
    pub edges: usize,
    #[serde(default)]
    pub missing: bool,
    #[serde(default)]
    pub loading: bool,
    #[serde(default)]
    pub rebuilding: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rebuild_phase: String,
    #[serde(default)]
    pub rebuild_percent: i64,
    #[serde(default)]
    pub unloaded: bool,
    #[serde(default)]
    pub last_index_unix: i64,
    #[serde(default)]
    pub index_health_error: String,
    #[serde(default)]
    pub failed_files: usize,
    #[serde(default)]
    pub index_degraded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexActiveTask {
    pub path: String,
    pub action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GortexPendingTask {
    pub path: String,
    pub action: String, // "tracking" | "untracking"
    pub started_at_unix: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexStoreRepoEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub workspace: String,
    #[serde(default)]
    pub last_indexed: Option<String>,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub indexed: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexCheckoutRemoval {
    #[serde(default)]
    pub running: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepoCheckout {
    #[serde(default)]
    pub root_path: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub coordinator_live: bool,
    #[serde(default)]
    pub removal: GortexCheckoutRemoval,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepoGraph {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub served: bool,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct GortexRepoFamily {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub checkouts: Vec<GortexRepoCheckout>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub graphs: Vec<GortexRepoGraph>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct GortexFamiliesResponse {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub families: Vec<GortexRepoFamily>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexRuntimeState {
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub backend_path: Option<String>,
    #[serde(default)]
    pub startup_phase: Option<String>,
    #[serde(default)]
    pub startup_started_at: Option<i64>,
    #[serde(default)]
    pub startup_updated_at: Option<i64>,
    #[serde(default)]
    pub migration_version: Option<i32>,
    #[serde(default)]
    pub migration_name: Option<String>,
    #[serde(default)]
    pub startup_error: Option<String>,
}

/// Deserializes a field that may be absent or explicit JSON `null` into `T::default()`.
pub(super) fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_lenient_platform<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<serde_json::Value>::deserialize(deserializer)?;
    match val {
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        _ => Ok(None),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GortexPromptDocOption {
    pub name: String,
    pub enabled: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct GortexPromptDocsRequest {
    #[serde(default)]
    pub switches: BTreeMap<String, bool>,
}

#[derive(Debug, Deserialize, Default)]
pub struct GortexPromptLanguageRequest {
    #[serde(default)]
    pub language: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct GortexPlatformActionRequest {
    #[serde(default, deserialize_with = "deserialize_lenient_platform")]
    pub platform: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GortexOperationRequest {
    pub path: String,
}

pub type GortexTrackRequest = GortexOperationRequest;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexOperationResponse {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warnings: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
pub struct GortexInstallRequest {
    pub tag_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexProjectRegistry {
    pub projects: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexReleaseOption {
    pub tag_name: String,
    pub name: String,
    pub published_at: String,
    pub prerelease: bool,
    pub available: bool,
    #[serde(skip_serializing_if = "String::is_empty", default)]
    pub asset_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexReleaseListResponse {
    pub releases: Vec<GortexReleaseOption>,
    pub page: usize,
    pub per_page: usize,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexDiagnosticsResponse {
    pub doctor_ok: bool,
    pub doctor_output: String,
    pub doctor_error: String,
    pub status_ok: bool,
    pub status_output: String,
    pub status_error: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexOwnedMCP {
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexOwnedProjectMCP {
    pub agent: String,
    pub project: String,
    pub path: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexOwnedProjectPrompt {
    pub project: String,
    pub agent: String,
    pub path: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexOwnedArtifact {
    pub kind: String,
    pub agent: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    pub fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handler_fingerprint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct GortexMCPOwnership {
    #[serde(default)]
    pub platforms: BTreeMap<String, GortexOwnedMCP>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub project_mcp: BTreeMap<String, GortexOwnedProjectMCP>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub project_prompts: BTreeMap<String, GortexOwnedProjectPrompt>,
    #[serde(default)]
    pub project_mcp_enabled: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty", default)]
    pub artifacts: BTreeMap<String, GortexOwnedArtifact>,
    #[serde(default)]
    pub user_path: bool,
    #[serde(default)]
    pub system_path: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GortexCodexTrustInfo {
    pub status: String,
    pub required: bool,
    pub notice: String,
    pub command: String,
    pub steps: Vec<String>,
    pub shell_opened: bool,
}
