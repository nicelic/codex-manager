use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

use super::bridge::{query_daemon_probe_outcome, DaemonProbeOutcome};
use super::integrations::*;
use super::ownership::*;
use super::project_mcp::*;
use super::prompt_language::{
    all_filenames_for_key, all_prompt_doc_filenames, doc_enabled_by_key, prompt_doc_filename,
    PromptLanguage, PROMPT_DOC_KEYS,
};
use super::reconcile::{
    clear_mcp_patrol_snapshots, ensure_gortex_watch_config,
    invalidate_global_agent_patrol_snapshots, invalidate_project_patrol_snapshots,
    pause_reconcile, read_gortex_config_repo_paths, refresh_watch_enforcer_snapshots,
    reload_gortex_daemon_async, remove_managed_gortex_yaml, remove_project_from_gortex_config,
    upsert_project_in_gortex_config, warm_global_agent_patrol_snapshots,
    warm_mcp_patrol_snapshots, warm_project_patrol_snapshots,
};
use super::types::*;
use super::windows::{
    query_gortex_user_path_status, register_gortex_user_path, remove_gortex_user_path,
};
use crate::common::downloader::{
    fetch_github_releases, parse_sha256_manifest, ScopedTempWorkDir,
};
use crate::common::process::{
    classify_gortex_command_line, find_all_gortex_bridge_pids, find_all_process_ids,
    invalidate_process_cache, is_pid_alive, is_process_running, new_silent_command,
    query_command_lines_for_pids, GortexProcessKind,
};
use crate::common::windows::{
    canonicalize_clean, clean_path_str, get_user_profile_dir,
    strip_windows_verbatim_prefix,
};

const GORTEX_REPO: &str = "zzet/gortex";
const GORTEX_EXECUTABLE_NAME: &str = "gortex.exe";
const GORTEX_WINDOWS_ASSET_NAME: &str = "gortex_windows_amd64.zip";
const GORTEX_PROCESS_STOP_TIMEOUT: Duration = Duration::from_secs(15);
const GORTEX_QUERY_TIMEOUT: Duration = Duration::from_secs(4);
const GORTEX_DIAGNOSTICS_TIMEOUT: Duration = Duration::from_secs(15);

type TrackedStatusCache = (Instant, Vec<GortexProjectInfo>, String, bool, Option<u32>);

static CACHED_VERSION: Mutex<Option<(Instant, String)>> = Mutex::new(None);
static CACHED_USER_PATH: Mutex<Option<bool>> = Mutex::new(None);
static CACHED_TRACKED_STATUS: Mutex<Option<TrackedStatusCache>> = Mutex::new(None);
static QUERY_DAEMON_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static ACTIVE_TASK: Mutex<Option<GortexActiveTask>> = Mutex::new(None);
static PENDING_TASKS: Mutex<Vec<GortexPendingTask>> = Mutex::new(Vec::new());
static RECENT_UNTRACK_SUPPRESS: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
static TASK_NOTICE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
static INSTALLING: Mutex<bool> = Mutex::new(false);
static GORTEX_LIFECYCLE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static APP_CONFIG_HANDLE: OnceLock<(Arc<tokio::sync::RwLock<crate::common::AppConfig>>, PathBuf)> =
    OnceLock::new();
static EVENT_SENDER: OnceLock<tokio::sync::broadcast::Sender<serde_json::Value>> = OnceLock::new();
static CACHED_MCP_ENABLED: AtomicBool = AtomicBool::new(false);
static CACHED_PATROL_ACTIVE: AtomicBool = AtomicBool::new(false);
static GORTEX_TRACK_ADMISSION_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static RECONCILE_FOLLOWUP_NEEDED: AtomicBool = AtomicBool::new(false);
static TRACK_TRIGGER_STATE: Mutex<Option<TrackTriggerState>> = Mutex::new(None);
static ACTIVE_TRACK_CLI_COUNT: AtomicUsize = AtomicUsize::new(0);
static ACTIVE_MANAGED_CLI_PIDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
static DAEMON_MONITOR_GENERATION: AtomicU64 = AtomicU64::new(0);
static TRACK_CANCEL_GENERATION: AtomicU64 = AtomicU64::new(0);
static DAEMON_STOP_GENERATION: AtomicU64 = AtomicU64::new(0);
static DAEMON_STARTUP_GRACE_ACTIVE: AtomicBool = AtomicBool::new(false);
static UNTRACK_WORKFLOW_STATES: OnceLock<Mutex<HashMap<String, UntrackWorkflowState>>> =
    OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UntrackWorkflowStage {
    WaitingDaemonReady {
        started_for_cleanup: bool,
    },
    WaitingNotIndexing {
        started_for_cleanup: bool,
    },
    PurgingInFlight,
    VerifyingPurge {
        primary_target: String,
        target_keys: Vec<String>,
        started_for_cleanup: bool,
        offline_config_only: bool,
        config_locked_ticks: u8,
        store_protocol_err_ticks: u8,
        store_residual_ticks: u8,
        reforget_attempted: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct UntrackWorkflowState {
    pub clean_path: String,
    pub stage: UntrackWorkflowStage,
    pub pre_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UntrackPatrolAction {
    None,
    StartPurge {
        started_for_cleanup: bool,
    },
    RetryStoreForget {
        forget_target: String,
    },
    FinalizeSuccess {
        target_keys: Vec<String>,
        started_for_cleanup: bool,
    },
    Fail {
        error: String,
        started_for_cleanup: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum UntrackPatrolDispatch {
    StartPurge {
        clean_path: String,
        started_for_cleanup: bool,
    },
    RetryStoreForget {
        clean_path: String,
        forget_target: String,
    },
    FinalizeSuccess {
        clean_path: String,
        target_keys: Vec<String>,
        started_for_cleanup: bool,
    },
    Fail {
        clean_path: String,
        error: String,
        started_for_cleanup: bool,
    },
}

pub(super) struct UntrackPatrolSnapshot<'a> {
    pub daemon_projs: &'a [GortexProjectInfo],
    pub config_paths: &'a [String],
    pub store_repos: &'a [GortexStoreRepoEntry],
    pub store_available: bool,
    pub store_err_is_protocol: bool,
    pub store_err_msg: Option<&'a str>,
    pub daemon_alive: bool,
    pub daemon_starting: bool,
    pub any_process_alive: bool,
}

fn untrack_workflow_states() -> &'static Mutex<HashMap<String, UntrackWorkflowState>> {
    UNTRACK_WORKFLOW_STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn evaluate_untrack_patrol_step(
    state: &mut UntrackWorkflowState,
    snapshot: &UntrackPatrolSnapshot<'_>,
) -> UntrackPatrolAction {
    let daemon_projs = snapshot.daemon_projs;
    let config_paths = snapshot.config_paths;
    let store_repos = snapshot.store_repos;
    let store_available = snapshot.store_available;
    let store_err_is_protocol = snapshot.store_err_is_protocol;
    let store_err_msg = snapshot.store_err_msg;
    let daemon_alive = snapshot.daemon_alive;
    let daemon_starting = snapshot.daemon_starting;
    let any_process_alive = snapshot.any_process_alive;
    let target_is_indexing = |keys: &[String]| {
        daemon_projs.iter().any(|p| {
            path_matches_any_key(&p.path, keys)
                && matches!(p.status.as_str(), "indexing" | "identity_pending")
        })
    };

    match &mut state.stage {
        UntrackWorkflowStage::WaitingDaemonReady {
            started_for_cleanup,
        } => {
            let started = *started_for_cleanup;
            if daemon_alive {
                if target_is_indexing(&state.pre_keys) {
                    state.stage = UntrackWorkflowStage::WaitingNotIndexing {
                        started_for_cleanup: started,
                    };
                    UntrackPatrolAction::None
                } else {
                    state.stage = UntrackWorkflowStage::PurgingInFlight;
                    UntrackPatrolAction::StartPurge {
                        started_for_cleanup: started,
                    }
                }
            } else if daemon_starting {
                UntrackPatrolAction::None
            } else if any_process_alive {
                UntrackPatrolAction::Fail {
                    error: "检测到 Gortex 进程异常未响应，无法彻底清理数据库图谱；请先点击“重置接管”恢复服务后再执行 untrack。".to_string(),
                    started_for_cleanup: started,
                }
            } else {
                UntrackPatrolAction::Fail {
                    error: "Gortex daemon 在启动初始化期间断开，请重试或执行“重置接管”。".to_string(),
                    started_for_cleanup: started,
                }
            }
        }
        UntrackWorkflowStage::WaitingNotIndexing {
            started_for_cleanup,
        } => {
            let started = *started_for_cleanup;
            if !daemon_alive {
                if daemon_starting {
                    state.stage = UntrackWorkflowStage::WaitingDaemonReady {
                        started_for_cleanup: started,
                    };
                    UntrackPatrolAction::None
                } else {
                    UntrackPatrolAction::Fail {
                        error: "Gortex daemon 在清理前断开连接，请重试或执行“重置接管”。".to_string(),
                        started_for_cleanup: started,
                    }
                }
            } else if target_is_indexing(&state.pre_keys) {
                UntrackPatrolAction::None
            } else {
                state.stage = UntrackWorkflowStage::PurgingInFlight;
                UntrackPatrolAction::StartPurge {
                    started_for_cleanup: started,
                }
            }
        }
        UntrackWorkflowStage::PurgingInFlight => UntrackPatrolAction::None,
        UntrackWorkflowStage::VerifyingPurge {
            primary_target: _,
            target_keys,
            started_for_cleanup,
            offline_config_only,
            config_locked_ticks,
            store_protocol_err_ticks,
            store_residual_ticks,
            reforget_attempted,
        } => {
            let started = *started_for_cleanup;
            if *offline_config_only {
                let still_in_config = config_paths
                    .iter()
                    .any(|p| path_matches_any_key(p, target_keys));
                if still_in_config {
                    *config_locked_ticks = config_locked_ticks.saturating_add(1);
                    if *config_locked_ticks >= 5 {
                        return UntrackPatrolAction::Fail {
                            error: "彻底 untrack 未完成：Gortex config.yaml 仍保留该项目记录（可能受 projects 配置锁定），本地记录未移除。".to_string(),
                            started_for_cleanup: started,
                        };
                    }
                    return UntrackPatrolAction::None;
                }
                if !store_available && store_err_is_protocol {
                    *store_protocol_err_ticks = store_protocol_err_ticks.saturating_add(1);
                    if *store_protocol_err_ticks >= 3 {
                        return UntrackPatrolAction::Fail {
                            error: format!(
                                "无法解析 Gortex store 数据库响应，无法确认清理结果: {}",
                                store_err_msg.unwrap_or("unknown")
                            ),
                            started_for_cleanup: started,
                        };
                    }
                    return UntrackPatrolAction::None;
                }
                if store_available
                    && store_repos
                        .iter()
                        .any(|r| path_matches_any_key(&r.path, target_keys))
                {
                    return UntrackPatrolAction::Fail {
                        error: "受管 store 数据库仍存在该项目残留，请先启动或重置 Gortex daemon 后重试 untrack。".to_string(),
                        started_for_cleanup: started,
                    };
                }
                return UntrackPatrolAction::FinalizeSuccess {
                    target_keys: target_keys.clone(),
                    started_for_cleanup: started,
                };
            }

            if !daemon_alive {
                if daemon_starting {
                    return UntrackPatrolAction::None;
                }
                return UntrackPatrolAction::Fail {
                    error: "Gortex daemon 在清理验证期间断开，无法确认数据库图谱已清理。".to_string(),
                    started_for_cleanup: started,
                };
            }

            let still_in_daemon = daemon_projs
                .iter()
                .any(|p| path_matches_any_key(&p.path, target_keys));
            let still_in_config = config_paths
                .iter()
                .any(|p| path_matches_any_key(p, target_keys));

            if still_in_config && !still_in_daemon {
                *config_locked_ticks = config_locked_ticks.saturating_add(1);
                if *config_locked_ticks >= 5 {
                    return UntrackPatrolAction::Fail {
                        error: "彻底 untrack 未完成：Gortex config.yaml 仍保留该项目记录（可能受 projects 配置锁定），本地记录未移除。".to_string(),
                        started_for_cleanup: started,
                    };
                }
            } else {
                *config_locked_ticks = 0;
            }

            if still_in_daemon || still_in_config {
                return UntrackPatrolAction::None;
            }

            if store_available {
                if let Some(residual) = store_repos
                    .iter()
                    .find(|r| path_matches_any_key(&r.path, target_keys))
                {
                    *store_residual_ticks = store_residual_ticks.saturating_add(1);
                    if *store_residual_ticks >= 5 && !*reforget_attempted {
                        *reforget_attempted = true;
                        let target = clean_path_str(&residual.path);
                        return UntrackPatrolAction::RetryStoreForget {
                            forget_target: if target.is_empty() {
                                residual.path.clone()
                            } else {
                                target
                            },
                        };
                    }
                    if *reforget_attempted && *store_residual_ticks >= 10 {
                        return UntrackPatrolAction::Fail {
                            error: "彻底 untrack 未完成：Gortex daemon 与配置已移除，但 store 数据库仍保留该项目记录，请重试或执行“重置接管”。".to_string(),
                            started_for_cleanup: started,
                        };
                    }
                    return UntrackPatrolAction::None;
                }
                return UntrackPatrolAction::FinalizeSuccess {
                    target_keys: target_keys.clone(),
                    started_for_cleanup: started,
                };
            }

            if store_err_is_protocol {
                *store_protocol_err_ticks = store_protocol_err_ticks.saturating_add(1);
                if *store_protocol_err_ticks >= 3 {
                    return UntrackPatrolAction::Fail {
                        error: format!(
                            "无法解析 Gortex store 数据库响应，终止 untrack 验证: {}",
                            store_err_msg.unwrap_or("unknown")
                        ),
                        started_for_cleanup: started,
                    };
                }
            }
            UntrackPatrolAction::None
        }
    }
}

const TRACK_PREPARING_DAEMON_SHIELD_GRACE: Duration = Duration::from_secs(15);
const TRACK_FINALIZING_SHIELD_GRACE: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrackTriggerStage {
    PreparingDaemon,
    InvokingCli,
    Finalizing,
}

#[derive(Debug, Clone)]
pub(super) struct TrackTriggerState {
    pub path: String,
    pub stage: TrackTriggerStage,
    pub stage_started_at: Instant,
}

#[derive(Default)]
pub(super) struct DaemonReadinessPollState {
    pub protocol_err_count: u8,
    pub serving_probe_miss_count: u8,
    pub zero_pid_ticks: u8,
    pub last_heavy_scan: Option<Instant>,
    pub wait_started_at: Option<Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DaemonReadyTick {
    Pending,
    Ready,
    Failed(String),
    ProcessExited,
    Cancelled,
}

struct ActiveTrackCliGuard;
impl ActiveTrackCliGuard {
    fn enter() -> Self {
        ACTIVE_TRACK_CLI_COUNT.fetch_add(1, Ordering::SeqCst);
        Self
    }
}
impl Drop for ActiveTrackCliGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_TRACK_CLI_COUNT.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
            Some(v.saturating_sub(1))
        });
    }
}

fn active_managed_cli_pids() -> &'static Mutex<HashSet<u32>> {
    ACTIVE_MANAGED_CLI_PIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(super) struct DaemonStartLockGuard(PathBuf);

impl Drop for DaemonStartLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct ActiveCliPidGuard(u32);

impl ActiveCliPidGuard {
    fn register(pid: u32) -> Self {
        if pid != 0 {
            let mut lock = active_managed_cli_pids()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            lock.insert(pid);
        }
        Self(pid)
    }
}

impl Drop for ActiveCliPidGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            let mut lock = active_managed_cli_pids()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            lock.remove(&self.0);
        }
    }
}

pub(super) fn filter_non_cli_gortex_pids<F>(all_pids: Vec<u32>, active_cli: &HashSet<u32>, is_alive_fn: F) -> Vec<u32>
where
    F: Fn(u32) -> bool,
{
    all_pids
        .into_iter()
        .filter(|pid| !active_cli.contains(pid) && is_alive_fn(*pid))
        .collect()
}

pub(super) fn filter_gortex_pids_by_role<F>(
    all_pids: Vec<u32>,
    active_cli: &HashSet<u32>,
    known_daemon_pids: &[u32],
    cmdlines: &HashMap<u32, String>,
    include_mcp_clients: bool,
    is_alive_fn: F,
) -> Vec<u32>
where
    F: Fn(u32) -> bool,
{
    all_pids
        .into_iter()
        .filter(|pid| !active_cli.contains(pid) && is_alive_fn(*pid))
        .filter(|pid| match cmdlines.get(pid).map(String::as_str) {
            Some(cmd) if !cmd.trim().is_empty() => match classify_gortex_command_line(cmd) {
                GortexProcessKind::Daemon => true,
                GortexProcessKind::McpClient => include_mcp_clients,
                GortexProcessKind::ShortCli => false,
                GortexProcessKind::Unknown => {
                    known_daemon_pids.is_empty() || known_daemon_pids.contains(pid)
                }
            },
            _ => known_daemon_pids.is_empty() || known_daemon_pids.contains(pid),
        })
        .collect()
}

pub(super) fn normalize_probe_repo_status(state: &str) -> &'static str {
    match state.trim().to_ascii_lowercase().as_str() {
        "indexing" | "loading" | "uninitialized" => "indexing",
        "identity_pending" => "identity_pending",
        "" | "unloaded" | "unindexed" => "unindexed",
        "ready" => "ready",
        "failed" => "failed",
        "prefix_collision" | "collision" => "collision",
        "missing" => "missing",
        "degraded" => "degraded",
        "empty" => "empty",
        "stopped" => "stopped",
        _ => "unknown",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreQueryError {
    Transient(String),
    Protocol(String),
}

impl StoreQueryError {
    pub fn message(&self) -> &str {
        match self {
            Self::Transient(m) | Self::Protocol(m) => m.as_str(),
        }
    }

    pub fn into_message(self) -> String {
        match self {
            Self::Transient(m) | Self::Protocol(m) => m,
        }
    }
}

pub(super) fn classify_store_repos_cli_output(
    ok: bool,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<Vec<GortexStoreRepoEntry>, StoreQueryError> {
    if !ok {
        let err = String::from_utf8_lossy(stderr).trim().to_string();
        let out = String::from_utf8_lossy(stdout).trim().to_string();
        let msg = if err.is_empty() { out } else { err };
        let lower = msg.to_ascii_lowercase();
        if lower.contains("unknown command")
            || lower.contains("unknown flag")
            || lower.contains("unknown shorthand flag")
            || lower.contains("corrupt")
            || lower.contains("malformed")
        {
            return Err(StoreQueryError::Protocol(msg));
        }
        return Err(StoreQueryError::Transient(msg));
    }
    serde_json::from_slice::<Option<Vec<GortexStoreRepoEntry>>>(stdout)
        .map(|opt| opt.unwrap_or_default())
        .map_err(|e| StoreQueryError::Protocol(format!("解析 gortex repos JSON 失败: {}", e)))
}

pub(super) fn resolve_daemon_status_json_parse_failure(
    probe_outcome: DaemonProbeOutcome,
) -> (Vec<GortexProjectInfo>, String, bool) {
    match probe_outcome {
        DaemonProbeOutcome::Ready(probe) => {
            let projects = GortexService::project_infos_from_probe(probe);
            let health = if projects
                .iter()
                .any(|p| matches!(p.status.as_str(), "indexing" | "identity_pending"))
            {
                "indexing".to_string()
            } else {
                "serving".to_string()
            };
            (projects, health, true)
        }
        DaemonProbeOutcome::TransientNotReady(_) | DaemonProbeOutcome::ProtocolError(_) => {
            (Vec::new(), "degraded".to_string(), false)
        }
    }
}

pub(super) fn read_daemon_stderr_tail(install_root: &Path, max_lines: usize) -> String {
    let run_dir = install_root.join("run");
    for name in ["daemon.stderr.log", "daemon.log"] {
        let p = run_dir.join(name);
        if let Ok(content) = fs::read_to_string(&p) {
            let lines: Vec<&str> = content
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            if !lines.is_empty() {
                let start = lines.len().saturating_sub(max_lines.max(1));
                return lines[start..].join(" | ");
            }
        }
    }
    String::new()
}

fn query_daemon_guard() -> &'static Mutex<()> {
    QUERY_DAEMON_LOCK.get_or_init(|| Mutex::new(()))
}

fn track_admission_lock() -> &'static tokio::sync::Mutex<()> {
    GORTEX_TRACK_ADMISSION_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn unix_timestamp_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Executes a child command silently with piped output and either a bounded wall-clock timeout
/// or an unbounded high-frequency cancellation check.
/// Uses bounded channel reads after process exit so leaked grandchild pipe handles on Windows cannot hang.
fn run_command_capture_with_policy<F>(
    executable: &Path,
    args: &[&str],
    env_vars: &[(String, String)],
    timeout: Option<Duration>,
    should_cancel: F,
) -> Result<std::process::Output, String>
where
    F: Fn() -> bool,
{
    let mut cmd = new_silent_command(executable);
    cmd.args(args);
    for (k, v) in env_vars {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("启动命令失败: {}", e))?;
    let _cli_pid_guard = ActiveCliPidGuard::register(child.id());
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let (tx_out, rx_out) = std::sync::mpsc::channel();
    let (tx_err, rx_err) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_pipe {
            let _ = out.read_to_end(&mut buf);
        }
        let _ = tx_out.send(buf);
    });
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_pipe {
            let _ = err.read_to_end(&mut buf);
        }
        let _ = tx_err.send(buf);
    });

    let deadline = timeout.map(|d| Instant::now() + d);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let stdout = rx_out
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap_or_default();
                let stderr = rx_err
                    .recv_timeout(Duration::from_millis(300))
                    .unwrap_or_default();
                return Ok(std::process::Output {
                    status,
                    stdout,
                    stderr,
                });
            }
            Ok(None) => {
                if let Some(dl) = deadline {
                    if Instant::now() >= dl {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "命令执行超时（{}秒）",
                            timeout.unwrap_or_default().as_secs()
                        ));
                    }
                }
                if should_cancel() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("任务已取消，终止等待 Gortex CLI".to_string());
                }
                std::thread::sleep(Duration::from_millis(if deadline.is_some() { 20 } else { 80 }));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("等待命令状态失败: {}", e));
            }
        }
    }
}

fn run_command_capture_timeout(
    executable: &Path,
    args: &[&str],
    env_vars: &[(String, String)],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    run_command_capture_with_policy(executable, args, env_vars, Some(timeout), || false)
}

pub fn gortex_lifecycle_lock() -> &'static tokio::sync::Mutex<()> {
    GORTEX_LIFECYCLE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UntrackCliOutcome {
    Forgotten,
    Untracked,
    NotTracked,
    Demoted,
    PreviewRequired,
    ConfigOnly,
    UnsupportedFlagOrCmd(String),
    Blocked(String),
    Failed(String),
}

pub fn classify_gortex_untrack_cli_output(
    success: bool,
    stdout: &str,
    stderr: &str,
) -> UntrackCliOutcome {
    let stdout_trim = stdout.trim();
    let stderr_trim = stderr.trim();
    let combined = if stderr_trim.is_empty() {
        stdout_trim.to_string()
    } else if stdout_trim.is_empty() {
        stderr_trim.to_string()
    } else {
        format!("{}\n{}", stdout_trim, stderr_trim)
    };
    let lower = combined.to_ascii_lowercase();

    if !success
        && (lower.contains("unknown command")
            || lower.contains("unknown flag")
            || lower.contains("unknown shorthand flag")
            || lower.contains("flag provided but not defined"))
    {
        return UntrackCliOutcome::UnsupportedFlagOrCmd(combined);
    }

    if stdout_trim.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout_trim) {
            if val.get("condition").and_then(|v| v.as_str()) == Some("repo_not_tracked") {
                return UntrackCliOutcome::NotTracked;
            }
            if val.get("demoted").and_then(|v| v.as_bool()) == Some(true) {
                return UntrackCliOutcome::Demoted;
            }
            if let Some(status) = val.get("status").and_then(|v| v.as_str()) {
                match status {
                    "forgotten" => return UntrackCliOutcome::Forgotten,
                    "untracked" | "evicted" => return UntrackCliOutcome::Untracked,
                    "demoted" => return UntrackCliOutcome::Demoted,
                    "preview" => {
                        let plan = val.get("plan").and_then(|v| v.as_str()).unwrap_or("");
                        if plan == "blocked" {
                            let blockers = val
                                .get("blockers")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|x| x.as_str())
                                        .collect::<Vec<_>>()
                                        .join("; ")
                                })
                                .unwrap_or_else(|| combined.clone());
                            return UntrackCliOutcome::Blocked(blockers);
                        }
                        return UntrackCliOutcome::PreviewRequired;
                    }
                    _ => {}
                }
            }
            if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
                return UntrackCliOutcome::Failed(err.to_string());
            }
        }
    }

    if lower.contains("[gortex] demoted") || lower.contains("automatic lane") {
        return UntrackCliOutcome::Demoted;
    }
    if lower.contains("(config only)") {
        return UntrackCliOutcome::ConfigOnly;
    }
    if lower.contains("repo_not_tracked")
        || lower.contains("is not covered by any tracked repository")
        || lower.contains("not currently tracked")
        || (lower.contains("not tracked") && !lower.contains("does not track"))
    {
        return UntrackCliOutcome::NotTracked;
    }
    if lower.contains("still wanted by")
        || lower.contains("cannot untrack")
        || lower.contains("cannot be untracked")
        || (lower.contains("blocked:") && !success)
    {
        return UntrackCliOutcome::Blocked(combined);
    }
    if !success {
        return UntrackCliOutcome::Failed(combined);
    }
    if lower.contains("confirm_required")
        || (lower.contains("--confirm") && (lower.contains("preview") || lower.contains("writes nothing")))
    {
        return UntrackCliOutcome::PreviewRequired;
    }
    UntrackCliOutcome::Untracked
}

pub fn has_gortex_database_files(install_root: &Path) -> bool {
    let data_dir = install_root.join("data");
    if !data_dir.is_dir() {
        return false;
    }
    let mut stack = vec![data_dir];
    let mut visited = 0usize;
    while let Some(dir) = stack.pop() {
        visited += 1;
        if visited > 256 {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
                    let ext_lower = ext.to_ascii_lowercase();
                    if ext_lower == "db" || ext_lower == "sqlite" || ext_lower == "sqlite3" {
                        return true;
                    }
                }
            }
        }
    }
    false
}

pub(super) fn paths_refer_same(a: &str, b: &str) -> bool {
    let ca = clean_path_str(a);
    let cb = clean_path_str(b);
    if ca.is_empty() || cb.is_empty() {
        return false;
    }
    if ca.eq_ignore_ascii_case(&cb) {
        return true;
    }
    let canon_a = Path::new(&ca)
        .exists()
        .then(|| canonicalize_clean(Path::new(&ca)).ok())
        .flatten()
        .map(|p| clean_path_str(&p.to_string_lossy()));
    let canon_b = Path::new(&cb)
        .exists()
        .then(|| canonicalize_clean(Path::new(&cb)).ok())
        .flatten()
        .map(|p| clean_path_str(&p.to_string_lossy()));

    if let Some(ref aa) = canon_a {
        if aa.eq_ignore_ascii_case(&cb) {
            return true;
        }
        if let Some(ref bb) = canon_b {
            if aa.eq_ignore_ascii_case(bb) {
                return true;
            }
        }
    }
    if let Some(ref bb) = canon_b {
        if ca.eq_ignore_ascii_case(bb) {
            return true;
        }
    }
    false
}

pub(super) fn path_list_contains(list: &[String], target: &str) -> bool {
    let clean_target = clean_path_str(target);
    if clean_target.is_empty() {
        return false;
    }
    list.iter().any(|item| paths_refer_same(item, &clean_target))
}

pub(super) fn path_matches_any_key(candidate: &str, keys: &[String]) -> bool {
    path_list_contains(keys, candidate)
}

pub(super) fn repo_key_matches(r: &GortexDaemonTrackedRepo, candidate: &str) -> bool {
    let cand = candidate.trim();
    if cand.is_empty() {
        return false;
    }
    if r.prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| p.eq_ignore_ascii_case(cand))
        .unwrap_or(false)
    {
        return true;
    }
    if r.name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| n.eq_ignore_ascii_case(cand))
        .unwrap_or(false)
    {
        return true;
    }
    let clean = clean_path_str(&r.path);
    Path::new(&clean)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|b| b.eq_ignore_ascii_case(cand))
        .unwrap_or(false)
}

fn is_blocking_lane_holder(holder: &GortexRepositoryLaneHolder) -> bool {
    if holder.batch.as_ref().map(|b| b.full).unwrap_or(false) {
        return true;
    }
    matches!(
        holder.kind.as_str(),
        "indexer.MultiIndexer.IndexRepo"
            | "indexer.MultiIndexer.coordinateRepositoryTopologyMutation"
            | "indexer.Indexer.IndexCtx"
            | "indexer.CheckoutLifecycle.BeginCheckoutMutation"
            | "indexer.CheckoutLifecycle.publishPromotedCorpus"
    )
}

pub fn classify_gortex_daemon_repo_with_status(
    r: &GortexDaemonTrackedRepo,
    st: &GortexDaemonStatusJsonResponse,
) -> (&'static str, bool, bool) {
    let has_blocking_work = st.work_outstanding.iter().any(|w| {
        !w.recovery_stopped
            && !w.prefix.is_empty()
            && repo_key_matches(r, &w.prefix)
            && w.kind == "retrack_in_progress"
    });
    let has_blocking_lane = st.repository_lanes.iter().any(|l| {
        repo_key_matches(r, &l.repo)
            && l.holder
                .as_ref()
                .map(is_blocking_lane_holder)
                .unwrap_or(false)
    });
    let rebuilding = r.rebuilding || has_blocking_work || has_blocking_lane;

    let background_busy = rebuilding
        || st.enrichment_complete == Some(false)
        || st
            .work_outstanding
            .iter()
            .any(|w| !w.recovery_stopped && (w.prefix.is_empty() || repo_key_matches(r, &w.prefix)))
        || st.repository_lanes.iter().any(|l| {
            repo_key_matches(r, &l.repo)
                && (l.holder.is_some() || l.lane_waiting > 0 || l.reconcile_queued > 0)
        });

    let status = if r.missing {
        "missing"
    } else if r.loading || rebuilding {
        "indexing"
    } else if r.unloaded {
        "unindexed"
    } else if r.index_degraded || r.failed_files > 0 || !r.index_health_error.trim().is_empty() {
        "degraded"
    } else if r.files == 0 && r.last_index_unix > 0 {
        "empty"
    } else {
        "ready"
    };

    (status, rebuilding, background_busy)
}

pub fn classify_gortex_daemon_repo_status(r: &GortexDaemonTrackedRepo) -> &'static str {
    classify_gortex_daemon_repo_with_status(r, &GortexDaemonStatusJsonResponse::default()).0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrackExecutionPlan {
    /// Daemon 启动 warmup 已直接接纳新写入的 config.yaml，无需再次调用 CLI
    AlreadyAdmittedByStart,
    /// 新插入 config.yaml 且尚未加载，优先用 `daemon reload` 让首轮建图直接带入 slug
    DaemonReloadThenFallbackTrack,
    /// 执行常规 `gortex track <path>`（如未索引重触发或 reload 未接纳时的兜底）
    CliTrack,
}

pub(super) fn choose_track_execution_plan(
    daemon_initially_ready: bool,
    config_inserted: bool,
    already_loaded_in_daemon: bool,
) -> TrackExecutionPlan {
    if already_loaded_in_daemon {
        if !daemon_initially_ready {
            TrackExecutionPlan::AlreadyAdmittedByStart
        } else {
            TrackExecutionPlan::CliTrack
        }
    } else if config_inserted {
        TrackExecutionPlan::DaemonReloadThenFallbackTrack
    } else {
        TrackExecutionPlan::CliTrack
    }
}

pub(super) fn should_reload_after_track(
    used_daemon_reload: bool,
    ran_cli_track: bool,
    config_inserted: bool,
    config_updated_after: bool,
    already_loaded_after: bool,
) -> bool {
    if config_updated_after || !already_loaded_after {
        return true;
    }
    !used_daemon_reload && ran_cli_track && config_inserted
}

fn project_display_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("project")
        .to_string()
}

pub fn build_gortex_project_infos(
    daemon_projs: Vec<GortexProjectInfo>,
    config_paths: &[String],
    local_tracked: &[String],
    running: bool,
    starting: bool,
    active_task: Option<&GortexActiveTask>,
) -> Vec<GortexProjectInfo> {
    let mut tracked_details: Vec<GortexProjectInfo> = Vec::new();

    let is_active_tracking = |p: &str| -> bool {
        active_task
            .map(|task| task.action == "track" && paths_refer_same(&task.path, p))
            .unwrap_or(false)
    };

    if running {
        for mut dp in daemon_projs {
            let clean = clean_path_str(&dp.path);
            if clean.is_empty()
                || tracked_details
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let in_local = path_list_contains(local_tracked, &clean);
            let in_config = path_list_contains(config_paths, &clean);
            dp.path = clean;
            dp.is_external = !in_local;
            dp.tracked = true;
            dp.in_config = in_config;
            dp.in_daemon = true;
            tracked_details.push(dp);
        }

        for cp in config_paths {
            let clean = clean_path_str(cp);
            if clean.is_empty()
                || tracked_details
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let in_local = path_list_contains(local_tracked, &clean);
            tracked_details.push(GortexProjectInfo {
                path: clean.clone(),
                name: project_display_name(&clean),
                status: "indexing".to_string(),
                files: None,
                nodes: None,
                is_external: !in_local,
                tracked: true,
                in_config: true,
                in_daemon: false,
                ..Default::default()
            });
        }

        for lp in local_tracked {
            let clean = clean_path_str(lp);
            if clean.is_empty()
                || tracked_details
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let active_track = is_active_tracking(&clean);
            tracked_details.push(GortexProjectInfo {
                path: clean.clone(),
                name: project_display_name(&clean),
                status: if active_track {
                    "indexing".to_string()
                } else {
                    "unindexed".to_string()
                },
                files: None,
                nodes: None,
                is_external: false,
                tracked: active_track,
                in_config: false,
                in_daemon: false,
                ..Default::default()
            });
        }
    } else {
        for cp in config_paths {
            let clean = clean_path_str(cp);
            if clean.is_empty()
                || tracked_details
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let in_local = path_list_contains(local_tracked, &clean);
            let active_track = is_active_tracking(&clean);
            tracked_details.push(GortexProjectInfo {
                path: clean.clone(),
                name: project_display_name(&clean),
                status: if active_track {
                    "indexing".to_string()
                } else if starting {
                    "starting".to_string()
                } else {
                    "stopped".to_string()
                },
                files: None,
                nodes: None,
                is_external: !in_local,
                tracked: true,
                in_config: true,
                in_daemon: false,
                ..Default::default()
            });
        }

        for lp in local_tracked {
            let clean = clean_path_str(lp);
            if clean.is_empty()
                || tracked_details
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let active_track = is_active_tracking(&clean);
            tracked_details.push(GortexProjectInfo {
                path: clean.clone(),
                name: project_display_name(&clean),
                status: if active_track {
                    "indexing".to_string()
                } else {
                    "unindexed".to_string()
                },
                files: None,
                nodes: None,
                is_external: false,
                tracked: active_track,
                in_config: false,
                in_daemon: false,
                ..Default::default()
            });
        }
    }

    tracked_details.sort_by_key(|a| a.path.to_lowercase());
    tracked_details
}

pub struct GortexService;

impl GortexService {
    /// 在指定目录下查找所有名称匹配 `gortex`（不区分大小写）的子目录，
    /// 兼容不同大小写命名（如 `gortex`、`Gortex`、`GORTEX`）。
    pub fn find_gortex_dirs_in(parent: &Path) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let Ok(entries) = fs::read_dir(parent) else {
            return dirs;
        };
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case("gortex")
            {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                let clean = strip_windows_verbatim_prefix(&path);
                if !dirs.contains(&clean) {
                    dirs.push(clean);
                }
            }
        }
        dirs
    }

    /// 查找主程序 exe 同级目录下所有名为 `gortex` 的目录（不区分大小写）
    pub fn find_sibling_gortex_dirs() -> Vec<PathBuf> {
        if let Ok(exe) = std::env::current_exe() {
            let clean_exe = strip_windows_verbatim_prefix(&exe);
            if let Some(parent) = clean_exe.parent() {
                return Self::find_gortex_dirs_in(parent);
            }
        }
        let fallback = strip_windows_verbatim_prefix(get_user_profile_dir()).join(".gortex");
        if fallback.is_dir() {
            vec![fallback]
        } else {
            Vec::new()
        }
    }

    /// 判断主程序 exe 同级目录下是否存在 `gortex` 目录（不区分大小写）
    pub fn sibling_gortex_dir_exists() -> bool {
        !Self::find_sibling_gortex_dirs().is_empty()
    }

    pub fn get_install_dir() -> PathBuf {
        if let Some(existing) = Self::find_sibling_gortex_dirs().into_iter().next() {
            return existing;
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                return strip_windows_verbatim_prefix(parent).join("Gortex");
            }
        }
        strip_windows_verbatim_prefix(get_user_profile_dir()).join(".gortex")
    }

    pub fn get_managed_executable_path() -> Option<PathBuf> {
        let managed = Self::get_install_dir().join("bin").join(GORTEX_EXECUTABLE_NAME);
        if managed.is_file() {
            return Some(managed);
        }
        None
    }

    pub fn get_executable_candidates() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(managed) = Self::get_managed_executable_path() {
            candidates.push(managed);
        }

        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join(GORTEX_EXECUTABLE_NAME);
                if candidate.is_file() {
                    candidates.push(candidate);
                }
                let candidate_no_ext = dir.join("gortex");
                if candidate_no_ext.is_file() {
                    candidates.push(candidate_no_ext);
                }
            }
        }

        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(PathBuf::from(local).join("Programs").join("gortex").join(GORTEX_EXECUTABLE_NAME));
        }

        let profile = get_user_profile_dir();
        candidates.push(profile.join("bin").join(GORTEX_EXECUTABLE_NAME));
        candidates.push(profile.join(".local").join("bin").join(GORTEX_EXECUTABLE_NAME));

        if let Ok(exe) = std::env::current_exe() {
            if let Some(base) = exe.parent() {
                candidates.push(base.join("Gortex").join("bin").join(GORTEX_EXECUTABLE_NAME));
                candidates.push(base.join("Gortex").join(GORTEX_EXECUTABLE_NAME));
                candidates.push(base.join(GORTEX_EXECUTABLE_NAME));
            }
        }

        let mut unique = Vec::new();
        for c in candidates {
            if let Ok(canonical) = canonicalize_clean(&c) {
                if canonical.is_file() && !unique.contains(&canonical) {
                    unique.push(canonical);
                }
            } else {
                let clean = strip_windows_verbatim_prefix(&c);
                if clean.is_file() && !unique.contains(&clean) {
                    unique.push(clean);
                }
            }
        }
        unique
    }

    pub fn get_executable_path() -> PathBuf {
        if let Some(managed) = Self::get_managed_executable_path() {
            return managed;
        }
        for candidate in Self::get_executable_candidates() {
            if candidate.is_file() {
                return candidate;
            }
        }
        Self::get_install_dir().join("bin").join(GORTEX_EXECUTABLE_NAME)
    }

    pub fn get_managed_env_vars(exe: &Path) -> Vec<(String, String)> {
        let root = if exe.starts_with(Self::get_install_dir()) {
            Self::get_install_dir()
        } else if let Some(parent) = exe.parent() {
            if parent.file_name().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("bin")).unwrap_or(false) {
                parent.parent().unwrap_or(parent).to_path_buf()
            } else {
                parent.to_path_buf()
            }
        } else {
            Self::get_install_dir()
        };

        vec![
            ("XDG_CONFIG_HOME".to_string(), root.join("config").to_string_lossy().to_string()),
            ("XDG_DATA_HOME".to_string(), root.join("data").to_string_lossy().to_string()),
            ("XDG_CACHE_HOME".to_string(), root.join("cache").to_string_lossy().to_string()),
            ("GORTEX_DAEMON_SOCKET".to_string(), root.join("run").join("daemon.sock").to_string_lossy().to_string()),
            ("GORTEX_DAEMON_PIDFILE".to_string(), root.join("run").join("daemon.pid").to_string_lossy().to_string()),
            ("GORTEX_DAEMON_LOGFILE".to_string(), root.join("run").join("daemon.log").to_string_lossy().to_string()),
            ("GORTEX_DAEMON_STATEFILE".to_string(), root.join("run").join("daemon.state.json").to_string_lossy().to_string()),
            ("GORTEX_RECONCILE_INTERVAL".to_string(), "1h".to_string()),
            ("GORTEX_DAEMON_IDLE_TIMEOUT".to_string(), "0".to_string()),
            ("GORTEX_INDEX_WORKERS".to_string(), "8".to_string()),
        ]
    }

    pub async fn run_gortex_cli_capture(
        timeout: Duration,
        executable: &Path,
        args: &[&str],
    ) -> Result<(bool, String, String), String> {
        let exe = executable.to_path_buf();
        let args_vec: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env_vars = Self::get_managed_env_vars(&exe);

        tokio::task::spawn_blocking(move || {
            let arg_refs: Vec<&str> = args_vec.iter().map(|s| s.as_str()).collect();
            let out = run_command_capture_timeout(&exe, &arg_refs, &env_vars, timeout)?;
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Ok((out.status.success(), stdout, stderr))
        })
        .await
        .map_err(|e| format!("后台命令执行异常: {}", e))?
    }

    pub(super) async fn run_gortex_cli_cancellable_capture<F>(
        executable: &Path,
        args: &[&str],
        should_cancel: F,
    ) -> Result<(bool, String, String), String>
    where
        F: Fn() -> bool + Send + 'static,
    {
        let exe = executable.to_path_buf();
        let args_vec: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let env_vars = Self::get_managed_env_vars(&exe);

        tokio::task::spawn_blocking(move || {
            let arg_refs: Vec<&str> = args_vec.iter().map(|s| s.as_str()).collect();
            let out = run_command_capture_with_policy(
                &exe,
                &arg_refs,
                &env_vars,
                None,
                should_cancel,
            )?;
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Ok((out.status.success(), stdout, stderr))
        })
        .await
        .map_err(|e| format!("后台命令执行异常: {}", e))?
    }

    pub async fn run_gortex_command_with_timeout(
        timeout: Duration,
        executable: &Path,
        args: &[&str],
    ) -> Result<String, String> {
        let (success, stdout, stderr) =
            Self::run_gortex_cli_capture(timeout, executable, args).await?;
        if success {
            Ok(stdout)
        } else if !stderr.is_empty() {
            Err(stderr)
        } else if !stdout.is_empty() {
            Err(stdout)
        } else {
            Err("命令执行失败".to_string())
        }
    }

    pub fn read_daemon_state() -> Option<GortexRuntimeState> {
        Self::read_daemon_state_at(&Self::get_install_dir())
    }

    fn read_daemon_state_at(install_root: &Path) -> Option<GortexRuntimeState> {
        let state_file = install_root.join("run").join("daemon.state.json");
        if let Ok(content) = fs::read_to_string(&state_file) {
            if let Ok(st) = serde_json::from_str::<GortexRuntimeState>(&content) {
                return Some(st);
            }
        }
        None
    }

    pub(super) fn known_daemon_state_pids(install_root: &Path) -> Vec<u32> {
        let mut pids = Vec::new();
        if let Some(pid) = Self::read_daemon_state_at(install_root)
            .and_then(|s| s.pid)
            .filter(|&p| p != 0)
        {
            pids.push(pid);
        }
        let pid_file = install_root.join("run").join("daemon.pid");
        if let Ok(content) = fs::read_to_string(&pid_file) {
            if let Ok(pid) = content.trim().parse::<u32>() {
                if pid != 0 && !pids.contains(&pid) {
                    pids.push(pid);
                }
            }
        }
        pids
    }

    /// 跨进程精确枚举当前真正存活的 `gortex daemon` 进程（显式刷新进程缓存并剔除短寿命 CLI 与 MCP 客户端）
    pub(super) fn find_live_gortex_daemon_pids(install_root: &Path) -> Vec<u32> {
        invalidate_process_cache();
        let all_pids = find_all_process_ids(GORTEX_EXECUTABLE_NAME);
        if all_pids.is_empty() {
            return Vec::new();
        }
        let active_cli = active_managed_cli_pids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let known = Self::known_daemon_state_pids(install_root);
        let cmdlines = query_command_lines_for_pids(&all_pids);
        filter_gortex_pids_by_role(all_pids, &active_cli, &known, &cmdlines, false, is_pid_alive)
    }

    pub(super) fn find_non_cli_gortex_pids() -> Vec<u32> {
        let active_cli = active_managed_cli_pids()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let raw = filter_non_cli_gortex_pids(
            find_all_process_ids(GORTEX_EXECUTABLE_NAME),
            &active_cli,
            is_pid_alive,
        );
        if raw.is_empty() {
            return raw;
        }
        let install_root = Self::get_install_dir();
        let known = Self::known_daemon_state_pids(&install_root);
        let need_disambiguate: Vec<u32> = raw
            .iter()
            .copied()
            .filter(|p| !known.contains(p))
            .collect();
        if need_disambiguate.is_empty() {
            return raw;
        }
        let cmdlines = query_command_lines_for_pids(&need_disambiguate);
        filter_gortex_pids_by_role(raw, &active_cli, &known, &cmdlines, true, is_pid_alive)
    }

    pub(super) fn classify_daemon_detailed_status_with_probe<F>(
        state: Option<&GortexRuntimeState>,
        file_pid: Option<u32>,
        startup_grace: bool,
        non_cli_pids: &[u32],
        is_alive_fn: F,
    ) -> (bool, bool, Option<u32>, Option<String>)
    where
        F: Fn(u32) -> bool,
    {
        // 1. 优先检查 daemon.state.json：防止 gortex 在 opening_store / migrating 期间提前创建 daemon.pid 导致误判就绪或失联
        if let Some(state) = state {
            let phase = state
                .startup_phase
                .clone()
                .unwrap_or_else(|| "starting".to_string());
            let effective_pid = state.pid.filter(|&p| p != 0).or(file_pid);
            let has_error = state
                .startup_error
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);

            if let Some(pid) = effective_pid {
                if is_alive_fn(pid) {
                    if phase == "failed" || has_error {
                        return (false, false, Some(pid), Some("unresponsive".to_string()));
                    }
                    if phase == "opening_store" || phase == "migrating" || phase == "starting" {
                        return (false, true, Some(pid), Some(phase));
                    }
                    if phase == "serving" {
                        return (true, false, Some(pid), Some(phase));
                    }
                }
            }
        }

        // 2. 校验 daemon.pid（仅当未处于 daemon.state.json 标注的初始化/失败阶段时使用）
        if let Some(pid) = file_pid.filter(|&p| p != 0) {
            if is_alive_fn(pid) {
                return (true, false, Some(pid), Some("serving".to_string()));
            }
        }

        // 3. 若刚触发受管 daemon 启动，在 daemon.state.json 落盘前短暂窗口内仍视存活的非 CLI 进程为 starting
        if startup_grace {
            if let Some(&pid) = non_cli_pids.first() {
                return (false, true, Some(pid), Some("starting".to_string()));
            }
        }

        // 4. 检查操作系统中是否有非 CLI 的残留/失联 gortex.exe 进程占用
        if let Some(&pid) = non_cli_pids.first() {
            return (false, false, Some(pid), Some("unresponsive".to_string()));
        }

        (false, false, None, None)
    }

    pub fn get_daemon_detailed_status() -> (bool, bool, Option<u32>, Option<String>) {
        let install_root = Self::get_install_dir();
        let pid_file = install_root.join("run").join("daemon.pid");
        let file_pid = fs::read_to_string(&pid_file)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&p| p != 0);
        let state = Self::read_daemon_state();
        let non_cli_pids = Self::find_non_cli_gortex_pids();
        let startup_grace = DAEMON_STARTUP_GRACE_ACTIVE.load(Ordering::SeqCst);

        Self::classify_daemon_detailed_status_with_probe(
            state.as_ref(),
            file_pid,
            startup_grace,
            &non_cli_pids,
            is_pid_alive,
        )
    }

    pub fn get_daemon_status() -> (bool, Option<u32>) {
        let (running, _, pid, _) = Self::get_daemon_detailed_status();
        (running, pid)
    }

    pub fn query_version(executable: &Path) -> String {
        {
            let lock = CACHED_VERSION.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((instant, ref ver)) = *lock {
                if instant.elapsed() < Duration::from_secs(5) {
                    return ver.clone();
                }
            }
        }

        let res = run_command_capture_timeout(executable, &["version"], &[], Duration::from_secs(3));
        let version = match res {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                text.lines().next().unwrap_or("").trim().to_string()
            }
            _ => String::new(),
        };

        if let Ok(mut lock) = CACHED_VERSION.lock() {
            *lock = Some((Instant::now(), version.clone()));
        }
        version
    }

    pub fn clear_tracked_status_cache() {
        if let Ok(mut lock) = CACHED_TRACKED_STATUS.lock() {
            *lock = None;
        }
    }

    pub fn query_daemon_probe_status(install_root: &Path) -> DaemonProbeOutcome {
        let sock = install_root.join("run").join("daemon.sock");
        if !sock.exists() {
            return DaemonProbeOutcome::TransientNotReady("daemon socket does not exist".to_string());
        }
        query_daemon_probe_outcome(&sock)
    }

    pub fn query_daemon_probe_fast(install_root: &Path) -> Option<super::bridge::DaemonProbeResult> {
        match Self::query_daemon_probe_status(install_root) {
            DaemonProbeOutcome::Ready(res) => Some(res),
            DaemonProbeOutcome::TransientNotReady(_) | DaemonProbeOutcome::ProtocolError(_) => None,
        }
    }

    pub(super) fn project_infos_from_probe(
        probe: super::bridge::DaemonProbeResult,
    ) -> Vec<GortexProjectInfo> {
        let mut projects: Vec<GortexProjectInfo> = Vec::new();
        for pr in probe.tracked_repos {
            let clean = clean_path_str(&pr.path);
            if clean.is_empty()
                || projects
                    .iter()
                    .any(|existing| paths_refer_same(&existing.path, &clean))
            {
                continue;
            }
            let status = normalize_probe_repo_status(&pr.state).to_string();
            let name = if pr.name.trim().is_empty() {
                if pr.prefix.trim().is_empty() {
                    project_display_name(&clean)
                } else {
                    pr.prefix
                }
            } else {
                pr.name
            };
            projects.push(GortexProjectInfo {
                path: clean,
                name,
                status,
                tracked: true,
                in_daemon: true,
                ..Default::default()
            });
        }
        projects
    }

    pub(super) fn query_gortex_store_repos_classified(
        executable: &Path,
        backend_path: Option<&Path>,
    ) -> Result<Vec<GortexStoreRepoEntry>, StoreQueryError> {
        let env_vars = Self::get_managed_env_vars(executable);
        let backend_str = backend_path.map(|p| p.to_string_lossy().to_string());
        let out = if let Some(ref bp) = backend_str {
            run_command_capture_timeout(
                executable,
                &["repos", "--json", "--backend-path", bp.as_str()],
                &env_vars,
                GORTEX_QUERY_TIMEOUT,
            )
            .map_err(StoreQueryError::Transient)?
        } else {
            run_command_capture_timeout(
                executable,
                &["repos", "--json"],
                &env_vars,
                GORTEX_QUERY_TIMEOUT,
            )
            .map_err(StoreQueryError::Transient)?
        };
        classify_store_repos_cli_output(out.status.success(), &out.stdout, &out.stderr)
    }

    pub fn query_gortex_store_repos(
        executable: &Path,
        backend_path: Option<&Path>,
    ) -> Result<Vec<GortexStoreRepoEntry>, String> {
        Self::query_gortex_store_repos_classified(executable, backend_path)
            .map_err(StoreQueryError::into_message)
    }

    pub fn query_gortex_repo_families(executable: &Path) -> Result<Vec<GortexRepoFamily>, String> {
        let env_vars = Self::get_managed_env_vars(executable);
        let out = run_command_capture_timeout(
            executable,
            &["repos", "families", "--format", "json"],
            &env_vars,
            GORTEX_QUERY_TIMEOUT,
        )?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return Err(if err.is_empty() { stdout } else { err });
        }
        let parsed: GortexFamiliesResponse = serde_json::from_slice(&out.stdout)
            .map_err(|e| format!("解析 gortex repos families JSON 失败: {}", e))?;
        Ok(parsed.families)
    }

    pub fn query_daemon_tracked_details(executable: &str) -> (Vec<GortexProjectInfo>, String, bool, Option<u32>) {
        let prev_snapshot = {
            let lock = CACHED_TRACKED_STATUS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((instant, ref list, ref health, alive, daemon_pid)) = *lock {
                if instant.elapsed() < Duration::from_secs(3) {
                    return (list.clone(), health.clone(), alive, daemon_pid);
                }
                Some((list.clone(), health.clone(), alive, daemon_pid))
            } else {
                None
            }
        };

        let _inflight_guard = query_daemon_guard().lock().unwrap_or_else(|e| e.into_inner());
        {
            let lock = CACHED_TRACKED_STATUS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((instant, ref list, ref health, alive, daemon_pid)) = *lock {
                if instant.elapsed() < Duration::from_secs(3) {
                    return (list.clone(), health.clone(), alive, daemon_pid);
                }
            }
        }

        let exe_path = Path::new(executable);
        let env_vars = Self::get_managed_env_vars(exe_path);

        let mut projects = Vec::new();
        let daemon_health;
        let daemon_active;
        let mut resolved_pid = None;

        // 优先使用带超时保护的 Gortex 原生结构化 JSON 状态接口，绝不持缓存锁执行阻塞命令
        let res = run_command_capture_timeout(
            exe_path,
            &["daemon", "status", "--format", "json"],
            &env_vars,
            GORTEX_QUERY_TIMEOUT,
        );
        match res {
            Ok(out) if out.status.success() => {
                if let Ok(st) = serde_json::from_slice::<GortexDaemonStatusJsonResponse>(&out.stdout) {
                    daemon_active = true;
                    resolved_pid = st.pid;

                    // 自动接管：校验并同步真实守护进程 PID 到受管 run/daemon.pid
                    if let Some(pid) = resolved_pid {
                        let install_root = Self::get_install_dir();
                        let pid_file = install_root.join("run").join("daemon.pid");
                        let need_sync = match fs::read_to_string(&pid_file) {
                            Ok(existing) => existing.trim().parse::<u32>().ok() != Some(pid),
                            Err(_) => true,
                        };
                        if need_sync {
                            let _ = fs::create_dir_all(install_root.join("run"));
                            let _ = fs::write(&pid_file, pid.to_string());
                            info!("已检测到存活的 Gortex daemon 进程 (PID: {}) 并自动受管接管写入 daemon.pid", pid);
                        }
                    }

                    for r in &st.tracked_repos {
                        let clean = clean_path_str(&r.path);
                        if clean.is_empty() {
                            continue;
                        }
                        if !projects
                            .iter()
                            .any(|existing: &GortexProjectInfo| paths_refer_same(&existing.path, &clean))
                        {
                            let (status_str, rebuilding, background_busy) =
                                classify_gortex_daemon_repo_with_status(r, &st);

                            let name = r
                                .name
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .or(r.prefix.as_deref().filter(|s| !s.is_empty()))
                                .map(str::to_string)
                                .unwrap_or_else(|| {
                                    Path::new(&clean)
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("project")
                                        .to_string()
                                });

                            projects.push(GortexProjectInfo {
                                path: clean,
                                name,
                                status: status_str.to_string(),
                                files: Some(r.files),
                                nodes: Some(r.nodes),
                                is_external: false,
                                tracked: true,
                                in_config: false,
                                in_daemon: true,
                                rebuilding,
                                background_busy,
                                failed_files: r.failed_files,
                                index_health_error: r.index_health_error.trim().to_string(),
                                ..Default::default()
                            });
                        }
                    }

                    let any_indexing = projects.iter().any(|p| p.status == "indexing");
                    daemon_health = if st.ready.unwrap_or(false) && !any_indexing {
                        "serving".to_string()
                    } else {
                        "indexing".to_string()
                    };
                } else {
                    let (fallback_projs, fallback_health, fallback_active) =
                        resolve_daemon_status_json_parse_failure(Self::query_daemon_probe_status(
                            &Self::get_install_dir(),
                        ));
                    projects = fallback_projs;
                    daemon_health = fallback_health;
                    daemon_active = fallback_active;
                }
            }
            Ok(out) => {
                let err_text = String::from_utf8_lossy(&out.stderr);
                let err_lower = err_text.to_ascii_lowercase();
                let (_, proc_starting, pid_opt, phase_opt) = Self::get_daemon_detailed_status();
                if proc_starting
                    || err_lower.contains("opening")
                    || err_lower.contains("migrating")
                    || err_lower.contains("identity_pending")
                {
                    resolved_pid = resolved_pid.or(pid_opt);
                    daemon_health = phase_opt.unwrap_or_else(|| "starting".to_string());
                    daemon_active = false;
                } else if err_text.contains("daemon not reachable") || err_text.contains("no gortex daemon is running") {
                    daemon_health = "stopped".to_string();
                    daemon_active = false;
                } else if err_text.contains("unknown --format") || err_text.contains("unknown command") {
                    if let Ok(txt_out) = run_command_capture_timeout(
                        exe_path,
                        &["status"],
                        &env_vars,
                        GORTEX_QUERY_TIMEOUT,
                    ) {
                        if txt_out.status.success() {
                            daemon_active = true;
                            let text = String::from_utf8_lossy(&txt_out.stdout);
                            daemon_health = if text.contains("(loading — warmup in progress)") {
                                "indexing".to_string()
                            } else {
                                "serving".to_string()
                            };
                            Self::parse_legacy_status_text(&text, &mut projects);
                        } else {
                            daemon_health = "stopped".to_string();
                            daemon_active = false;
                        }
                    } else {
                        daemon_health = "stopped".to_string();
                        daemon_active = false;
                    }
                } else {
                    daemon_health = "degraded".to_string();
                    daemon_active = false;
                }
            }
            Err(_) => {
                // 超时回退：若进程仍活着或 socket probe 可达，保留上一次有效列表或 probe 结果，禁止双方均失败时假报 serving/indexing
                let install_root = Self::get_install_dir();
                let (proc_running, proc_starting, pid_opt, phase_opt) =
                    Self::get_daemon_detailed_status();
                if proc_running || proc_starting {
                    resolved_pid = pid_opt;
                    let mut used_prev = false;
                    if let Some((prev_list, _, _, _)) = prev_snapshot {
                        if !prev_list.is_empty() {
                            projects = prev_list;
                            used_prev = true;
                        }
                    }
                    let mut probe_ready = false;
                    if !used_prev {
                        if let Some(probe) = Self::query_daemon_probe_fast(&install_root) {
                            projects = Self::project_infos_from_probe(probe);
                            probe_ready = true;
                        }
                    }
                    if proc_starting {
                        daemon_active = false;
                        daemon_health = phase_opt.unwrap_or_else(|| "starting".to_string());
                    } else if used_prev || probe_ready {
                        daemon_active = true;
                        daemon_health = "indexing".to_string();
                    } else {
                        daemon_active = false;
                        daemon_health = "degraded".to_string();
                    }
                } else {
                    daemon_health = "stopped".to_string();
                    daemon_active = false;
                }
            }
        }

        if !matches!(
            daemon_health.as_str(),
            "opening_store" | "migrating" | "starting"
        ) {
            if let Ok(mut lock) = CACHED_TRACKED_STATUS.lock() {
                *lock = Some((
                    Instant::now(),
                    projects.clone(),
                    daemon_health.clone(),
                    daemon_active,
                    resolved_pid,
                ));
            }
        }
        (projects, daemon_health, daemon_active, resolved_pid)
    }

    fn parse_legacy_status_text(text: &str, projects: &mut Vec<GortexProjectInfo>) {
        let mut in_tracked_repos = false;
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.to_lowercase().starts_with("tracked repos:") {
                in_tracked_repos = true;
                continue;
            }
            if !in_tracked_repos {
                continue;
            }
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with("missing repositories:") || trimmed.starts_with("warning:") {
                break;
            }

            // 寻找 Windows 路径冒号 :\ 或 :/ 或 Unix 路径 /
            let path_start_opt = if let Some(idx) = trimmed.find(":\\") {
                if idx > 0 { Some(idx - 1) } else { None }
            } else if let Some(idx) = trimmed.find(":/") {
                if idx > 0 { Some(idx - 1) } else { None }
            } else if trimmed.starts_with('/') {
                Some(0)
            } else {
                None
            };

            if let Some(path_start) = path_start_opt {
                let before_path = trimmed[..path_start].trim();
                let name = if let Some(ws_idx) = before_path.find('[') {
                    before_path[..ws_idx].trim().to_string()
                } else {
                    before_path.split_whitespace().next().unwrap_or("").to_string()
                };

                let after_start = &trimmed[path_start..];
                let (raw_path, raw_suffix) = if let Some(sep_idx) = after_start.find("  ") {
                    (after_start[..sep_idx].trim(), after_start[sep_idx..].trim())
                } else {
                    (after_start.trim(), "")
                };

                let clean_path = clean_path_str(raw_path);
                if !clean_path.is_empty()
                    && !projects
                        .iter()
                        .any(|existing: &GortexProjectInfo| paths_refer_same(&existing.path, &clean_path))
                {
                    let mut status = "ready".to_string();
                    let mut files = None;
                    let mut nodes = None;

                    if raw_suffix.contains("loading — warmup in progress") {
                        status = "indexing".to_string();
                    } else if raw_suffix.contains("MISSING") {
                        status = "missing".to_string();
                    } else if raw_suffix.contains("DEGRADED") {
                        status = "degraded".to_string();
                    } else if raw_suffix.contains("not indexed") {
                        status = "unindexed".to_string();
                    } else if raw_suffix.contains("EMPTY") {
                        status = "empty".to_string();
                    } else if raw_suffix.starts_with('(') {
                        status = "ready".to_string();
                        for part in raw_suffix.trim_matches(|c| c == '(' || c == ')').split(',') {
                            let p_trim = part.trim();
                            if let Some(idx) = p_trim.find("files") {
                                if let Ok(num) = p_trim[..idx].trim().parse::<usize>() {
                                    files = Some(num);
                                }
                            } else if let Some(idx) = p_trim.find("nodes") {
                                if let Ok(num) = p_trim[..idx].trim().parse::<usize>() {
                                    nodes = Some(num);
                                }
                            }
                        }
                    }

                    projects.push(GortexProjectInfo {
                        path: clean_path,
                        name: if name.is_empty() { "project".to_string() } else { name },
                        status,
                        files,
                        nodes,
                        is_external: false,
                        tracked: true,
                        in_config: false,
                        in_daemon: true,
                        ..Default::default()
                    });
                }
            }
        }
    }

    pub fn query_daemon_tracked_projects(executable: &str) -> Vec<String> {
        let (details, _, _, _) = Self::query_daemon_tracked_details(executable);
        details.into_iter().map(|d| d.path).collect()
    }

    pub fn register_app_config_handle(
        config: Arc<tokio::sync::RwLock<crate::common::AppConfig>>,
        path: PathBuf,
    ) {
        let _ = APP_CONFIG_HANDLE.set((config, path));
    }

    pub fn app_config_path() -> PathBuf {
        if let Some((_, p)) = APP_CONFIG_HANDLE.get() {
            return p.clone();
        }
        crate::common::config::default_config_path()
    }

    pub fn read_app_config() -> crate::common::AppConfig {
        let cfg_path = Self::app_config_path();
        if cfg_path.is_file() {
            if let Ok(content) = fs::read_to_string(&cfg_path) {
                if let Ok(mut cfg) = serde_yaml::from_str::<crate::common::AppConfig>(&content) {
                    cfg.gortex_mcp_enabled = if cfg.gortex_mcp_enabled != 0 { 1 } else { 0 };
                    cfg.normalize_gortex_switches();
                    CACHED_MCP_ENABLED.store(cfg.is_gortex_mcp_enabled(), Ordering::SeqCst);
                    CACHED_PATROL_ACTIVE.store(cfg.has_any_patrol_target(), Ordering::SeqCst);
                    return cfg;
                }
            }
        }
        crate::common::AppConfig::default()
    }

    fn apply_config_to_caches(cfg: &crate::common::AppConfig) {
        CACHED_MCP_ENABLED.store(cfg.is_gortex_mcp_enabled(), Ordering::SeqCst);
        CACHED_PATROL_ACTIVE.store(cfg.has_any_patrol_target(), Ordering::SeqCst);
        if let Some((lock, _)) = APP_CONFIG_HANDLE.get() {
            if let Ok(mut guard) = lock.try_write() {
                guard.copy_gortex_fields_from(cfg);
            }
        }
    }

    pub fn update_app_config_and_sync<F>(mutator: F) -> Result<crate::common::AppConfig, String>
    where
        F: FnOnce(&mut crate::common::AppConfig),
    {
        let cfg_path = Self::app_config_path();
        let updated = crate::common::config::update_app_config_file(&cfg_path, mutator)?;
        Self::apply_config_to_caches(&updated);
        Ok(updated)
    }

    pub fn is_mcp_enabled_cached() -> bool {
        CACHED_MCP_ENABLED.load(Ordering::SeqCst)
    }

    pub fn is_patrol_active_cached() -> bool {
        CACHED_PATROL_ACTIVE.load(Ordering::SeqCst)
    }

    pub fn has_any_patrol_target() -> bool {
        Self::read_app_config().has_any_patrol_target()
    }

    pub fn ensure_project_mcp_defaults(entries: &[(String, bool)]) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        Self::update_app_config_and_sync(|cfg| {
            for (proj, default_enabled) in entries {
                if !cfg.has_project_mcp_switch_entry(proj) {
                    cfg.set_project_mcp_enabled(proj, *default_enabled);
                }
            }
        })?;
        Ok(())
    }

    pub fn is_mcp_enabled() -> bool {
        let cfg_path = Self::app_config_path();
        if cfg_path.is_file() {
            if let Ok(content) = fs::read_to_string(&cfg_path) {
                if let Ok(val) = serde_yaml::from_str::<serde_yaml::Value>(&content) {
                    if val
                        .as_mapping()
                        .map(|m| m.contains_key(serde_yaml::Value::String("gortex_mcp_enabled".to_string())))
                        .unwrap_or(false)
                    {
                        if let Ok(cfg) = serde_yaml::from_str::<crate::common::AppConfig>(&content) {
                            let enabled = cfg.is_gortex_mcp_enabled();
                            CACHED_MCP_ENABLED.store(enabled, Ordering::SeqCst);
                            CACHED_PATROL_ACTIVE.store(cfg.has_any_patrol_target(), Ordering::SeqCst);
                            return enabled;
                        }
                    }
                }
            }
        }
        let install_root = Self::get_install_dir();
        let enabled = read_gortex_ownership(&install_root)
            .map(|o| o.project_mcp_enabled)
            .unwrap_or(false);
        CACHED_MCP_ENABLED.store(enabled, Ordering::SeqCst);
        enabled
    }

    pub fn set_mcp_enabled(enabled: bool) -> Result<(), String> {
        let val = if enabled { 1 } else { 0 };
        Self::update_app_config_and_sync(|cfg| {
            cfg.gortex_mcp_enabled = val;
        })?;
        let install_root = Self::get_install_dir();
        if install_root.is_dir() || gortex_ownership_path(&install_root).is_file() || enabled {
            if let Ok(mut ownership) = read_gortex_ownership(&install_root) {
                if ownership.project_mcp_enabled != enabled {
                    ownership.project_mcp_enabled = enabled;
                    let _ = write_gortex_ownership(&install_root, &ownership);
                }
            }
        }
        Ok(())
    }

    pub fn reload_app_config_cache_from_disk() {
        let cfg_path = Self::app_config_path();
        if !cfg_path.is_file() {
            return;
        }
        let Ok(content) = fs::read_to_string(&cfg_path) else {
            return;
        };
        let Ok(mut cfg) = serde_yaml::from_str::<crate::common::AppConfig>(&content) else {
            return;
        };
        cfg.gortex_mcp_enabled = if cfg.gortex_mcp_enabled != 0 { 1 } else { 0 };
        cfg.normalize_gortex_switches();
        Self::apply_config_to_caches(&cfg);
    }

    pub async fn sync_app_state_config(state: &crate::state::AppState) {
        let cfg = Self::read_app_config();
        let tracked = Self::get_tracked_projects();
        let mut guard = state.config.write().await;
        guard.copy_gortex_fields_from(&cfg);
        guard.gortex_tracked_projects = tracked;
    }

    fn read_legacy_projects_json_only() -> Vec<String> {
        let mut clean: Vec<String> = Vec::new();
        let path = Self::get_project_registry_path();
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(reg) = serde_json::from_str::<GortexProjectRegistry>(&content) {
                for p in reg.projects {
                    let c = clean_path_str(&p);
                    if !c.is_empty() {
                        clean.push(c);
                    }
                }
            }
        }
        if clean.is_empty() {
            let legacy = crate::common::config::runtime_config_dir().join("gortex-projects.json");
            if let Ok(content) = fs::read_to_string(&legacy) {
                if let Ok(reg) = serde_json::from_str::<GortexProjectRegistry>(&content) {
                    for p in reg.projects {
                        let c = clean_path_str(&p);
                        if !c.is_empty() {
                            clean.push(c);
                        }
                    }
                }
            }
        }
        clean.sort();
        clean.dedup();
        clean
    }

    pub async fn migrate_and_sync_app_config_on_startup(state: &crate::state::AppState) {
        let cfg_path = &state.config_path;
        let (has_enabled_key, has_tracked_key, has_platform_switches_key, has_project_switches_key) =
            if cfg_path.is_file() {
                fs::read_to_string(cfg_path)
                    .ok()
                    .and_then(|s| serde_yaml::from_str::<serde_yaml::Value>(&s).ok())
                    .and_then(|v| {
                        v.as_mapping().map(|m| {
                            (
                                m.contains_key(serde_yaml::Value::String("gortex_mcp_enabled".to_string())),
                                m.contains_key(serde_yaml::Value::String("gortex_tracked_projects".to_string())),
                                m.contains_key(serde_yaml::Value::String("gortex_platform_switches".to_string())),
                                m.contains_key(serde_yaml::Value::String("gortex_project_mcp_switches".to_string())),
                            )
                        })
                    })
                    .unwrap_or((false, false, false, false))
            } else {
                (false, false, false, false)
            };

        let install_root = Self::get_install_dir();
        let sibling_gortex_exists = Self::sibling_gortex_dir_exists();
        let legacy_tracked = if !sibling_gortex_exists {
            // 启动时主程序同级 gortex 目录（不区分大小写）不存在：清空或保持为空，避免重装后复活旧 track 记录
            Some(Vec::new())
        } else if !has_tracked_key {
            Some(Self::read_legacy_projects_json_only())
        } else {
            None
        };
        let legacy_enabled = if !has_enabled_key {
            Some(
                read_gortex_ownership(&install_root)
                    .map(|o| if o.project_mcp_enabled { 1 } else { 0 })
                    .unwrap_or(0),
            )
        } else {
            None
        };

        if let Ok(updated_cfg) = crate::common::config::update_app_config_file(cfg_path, |cfg| {
            if !sibling_gortex_exists {
                cfg.gortex_tracked_projects.clear();
            } else if let Some(ref t) = legacy_tracked {
                cfg.gortex_tracked_projects = t.clone();
            } else {
                let mut clean: Vec<String> = cfg
                    .gortex_tracked_projects
                    .iter()
                    .map(|p| clean_path_str(p))
                    .filter(|p| !p.is_empty())
                    .collect();
                clean.sort();
                clean.dedup();
                cfg.gortex_tracked_projects = clean;
            }
            if let Some(e) = legacy_enabled {
                cfg.gortex_mcp_enabled = e;
            }
            let master_on = cfg.is_gortex_mcp_enabled();
            if !has_platform_switches_key {
                for &agent in GORTEX_AGENTS {
                    cfg.set_platform_mcp_enabled(agent, master_on);
                }
            } else {
                for &agent in GORTEX_AGENTS {
                    if !cfg.gortex_platform_switches.contains_key(agent) {
                        cfg.set_platform_mcp_enabled(agent, false);
                    }
                }
            }
            if !has_project_switches_key {
                let tracked_snapshot = cfg.gortex_tracked_projects.clone();
                for proj in &tracked_snapshot {
                    cfg.set_project_mcp_enabled(proj, master_on);
                }
            }
        }) {
            let enabled = updated_cfg.is_gortex_mcp_enabled();
            CACHED_MCP_ENABLED.store(enabled, Ordering::SeqCst);
            CACHED_PATROL_ACTIVE.store(updated_cfg.has_any_patrol_target(), Ordering::SeqCst);
            let tracked = updated_cfg.gortex_tracked_projects.clone();
            {
                let mut guard = state.config.write().await;
                guard.copy_gortex_fields_from(&updated_cfg);
                guard.gortex_tracked_projects = tracked.clone();
            }
            // 同步一份到 Gortex/config/projects.json（供 gortex-bridge 读取）与 mcp-ownership.json
            if install_root.is_dir() || Self::get_project_registry_path().is_file() {
                let reg_path = Self::get_project_registry_path();
                if let Some(p) = reg_path.parent() {
                    let _ = fs::create_dir_all(p);
                }
                if let Ok(data) = serde_json::to_string_pretty(&GortexProjectRegistry { projects: tracked }) {
                    let _ = fs::write(&reg_path, format!("{}\n", data));
                }
            }
            if gortex_ownership_path(&install_root).is_file() || enabled {
                if let Ok(mut ownership) = read_gortex_ownership(&install_root) {
                    if ownership.project_mcp_enabled != enabled {
                        ownership.project_mcp_enabled = enabled;
                        let _ = write_gortex_ownership(&install_root, &ownership);
                    }
                }
            }
        }
    }

    pub fn get_project_registry_path() -> PathBuf {
        Self::get_install_dir().join("config").join("projects.json")
    }

    /// 当主程序同级 `gortex` 目录（不区分大小写）不存在时，清理指定 `config.yaml` 中的 `gortex_tracked_projects`；
    /// 保留用户已配置的 MCP 开关与 PATH，不改动其他字段。
    pub(super) fn clear_tracked_projects_in_config_file(
        cfg_path: &Path,
    ) -> Option<crate::common::AppConfig> {
        if !cfg_path.is_file() {
            return None;
        }
        let content = fs::read_to_string(cfg_path).ok()?;
        let parsed = serde_yaml::from_str::<crate::common::AppConfig>(&content).ok()?;
        if parsed.gortex_tracked_projects.is_empty() {
            return None;
        }
        crate::common::config::update_app_config_file(cfg_path, |cfg| {
            cfg.gortex_tracked_projects.clear();
        })
        .ok()
    }

    /// 当主程序同级 `gortex` 目录（不区分大小写）不存在时（例如被用户手动删除）：
    /// 清空 `config/config.yaml` 中保存的 `gortex_tracked_projects` 与内存状态，使 UI track 列表为空；
    /// 注意：按需求在用户手动删目录场景下不改动用户已注册的 MCP 与 PATH。
    fn clear_tracked_projects_when_gortex_dir_missing() {
        Self::clear_tracked_status_cache();
        Self::clear_active_task();
        {
            let mut lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
            lock.clear();
        }
        let cfg_path = Self::app_config_path();
        if let Some(updated) = Self::clear_tracked_projects_in_config_file(&cfg_path) {
            Self::apply_config_to_caches(&updated);
        }
        if let Some((lock, _)) = APP_CONFIG_HANDLE.get() {
            if let Ok(mut guard) = lock.try_write() {
                guard.gortex_tracked_projects.clear();
            }
        }
    }

    pub fn get_tracked_projects() -> Vec<String> {
        // 主程序同级目录下不存在任何 gortex 目录（不区分大小写）时，直接清空本地记录并返回空列表
        if !Self::sibling_gortex_dir_exists() {
            Self::clear_tracked_projects_when_gortex_dir_missing();
            return Vec::new();
        }
        let cfg_path = Self::app_config_path();
        if cfg_path.is_file() {
            if let Ok(content) = fs::read_to_string(&cfg_path) {
                if let Ok(val) = serde_yaml::from_str::<serde_yaml::Value>(&content) {
                    if val
                        .as_mapping()
                        .map(|m| m.contains_key(serde_yaml::Value::String("gortex_tracked_projects".to_string())))
                        .unwrap_or(false)
                    {
                        if let Ok(cfg) = serde_yaml::from_str::<crate::common::AppConfig>(&content) {
                            let mut clean: Vec<String> = cfg
                                .gortex_tracked_projects
                                .into_iter()
                                .map(|p| clean_path_str(&p))
                                .filter(|p| !p.is_empty())
                                .collect();
                            clean.sort();
                            clean.dedup();
                            return clean;
                        }
                    }
                }
            }
        }

        Self::read_legacy_projects_json_only()
    }

    pub fn save_tracked_projects(projects: &[String]) -> Result<(), String> {
        let mut clean: Vec<String> = projects
            .iter()
            .map(|p| clean_path_str(p))
            .filter(|p| !p.is_empty())
            .collect();
        clean.sort();
        clean.dedup();

        let cfg_path = Self::app_config_path();
        crate::common::config::update_app_config_file(&cfg_path, |cfg| {
            cfg.gortex_tracked_projects = clean.clone();
        })?;
        if let Some((lock, _)) = APP_CONFIG_HANDLE.get() {
            if let Ok(mut guard) = lock.try_write() {
                guard.gortex_tracked_projects = clean.clone();
            }
        }

        let install_root = Self::get_install_dir();
        let path = Self::get_project_registry_path();
        if install_root.is_dir() || path.is_file() {
            if let Some(p) = path.parent() {
                let _ = fs::create_dir_all(p);
            }
            let reg = GortexProjectRegistry { projects: clean };
            let data = serde_json::to_string_pretty(&reg).map_err(|e| format!("序列化项目列表失败: {}", e))?;
            fs::write(&path, format!("{}\n", data)).map_err(|e| format!("写入项目列表失败: {}", e))?;
        }
        Ok(())
    }

    pub fn register_event_sender(sender: tokio::sync::broadcast::Sender<serde_json::Value>) {
        let _ = EVENT_SENDER.set(sender);
    }

    pub fn broadcast_status_update_async() {
        let Some(sender) = EVENT_SENDER.get().cloned() else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        tokio::spawn(async move {
            let status = tokio::task::spawn_blocking(Self::get_status).await;
            if let Ok(gortex_data) = status {
                let event = serde_json::json!({
                    "type": "status",
                    "timestamp": chrono::Utc::now().to_rfc3339(),
                    "gortex": gortex_data,
                });
                let _ = sender.send(event);
            }
        });
    }

    pub async fn sync_app_config_handle_from_disk() {
        let Some((lock, cfg_path)) = APP_CONFIG_HANDLE.get() else {
            return;
        };
        if !cfg_path.is_file() {
            return;
        }
        let Ok(content) = fs::read_to_string(cfg_path) else {
            return;
        };
        let Ok(mut disk_cfg) = serde_yaml::from_str::<crate::common::AppConfig>(&content) else {
            return;
        };
        disk_cfg.gortex_mcp_enabled = if disk_cfg.gortex_mcp_enabled != 0 { 1 } else { 0 };
        disk_cfg.normalize_gortex_switches();
        CACHED_MCP_ENABLED.store(disk_cfg.is_gortex_mcp_enabled(), Ordering::SeqCst);
        CACHED_PATROL_ACTIVE.store(disk_cfg.has_any_patrol_target(), Ordering::SeqCst);
        let mut guard = lock.write().await;
        guard.copy_gortex_fields_from(&disk_cfg);
    }

    pub fn upsert_pending_task(path: &str, action: &str, message: Option<String>) {
        Self::upsert_pending_task_at(path, action, message, unix_timestamp_now());
    }

    fn upsert_pending_task_at(
        path: &str,
        action: &str,
        message: Option<String>,
        started_at_unix: i64,
    ) {
        let clean = clean_path_str(path);
        if clean.is_empty() {
            return;
        }
        let mut lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
        lock.retain(|t| !paths_refer_same(&t.path, &clean));
        lock.push(GortexPendingTask {
            path: clean,
            action: action.to_string(),
            started_at_unix,
            message,
        });
    }

    #[cfg(test)]
    pub(super) fn upsert_pending_task_with_timestamp_for_test(
        path: &str,
        action: &str,
        started_at_unix: i64,
        message: Option<String>,
    ) {
        Self::upsert_pending_task_at(path, action, message, started_at_unix);
    }

    pub fn remove_pending_task(path: &str, expected_action: Option<&str>) {
        let mut lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
        lock.retain(|t| {
            let same_path = paths_refer_same(&t.path, path);
            let same_action = expected_action.map(|a| t.action == a).unwrap_or(true);
            !(same_path && same_action)
        });
    }

    pub fn get_pending_tasks() -> Vec<GortexPendingTask> {
        // 真实建图中的任务不设壁钟时间上限；是否完成或幽灵任务超时由 reconcile_tracks_once 统一判定
        PENDING_TASKS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn set_reconcile_followup_needed(needed: bool) {
        RECONCILE_FOLLOWUP_NEEDED.store(needed, Ordering::SeqCst);
    }

    pub fn needs_reconcile_followup() -> bool {
        RECONCILE_FOLLOWUP_NEEDED.load(Ordering::SeqCst)
    }

    fn set_track_trigger_stage(path: &str, stage: TrackTriggerStage) {
        let clean = clean_path_str(path);
        if clean.is_empty() {
            return;
        }
        let mut lock = TRACK_TRIGGER_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *lock = Some(TrackTriggerState {
            path: clean,
            stage,
            stage_started_at: Instant::now(),
        });
    }

    fn clear_track_trigger_state() {
        let mut lock = TRACK_TRIGGER_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *lock = None;
    }

    pub(super) fn is_track_trigger_running() -> bool {
        TRACK_TRIGGER_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub(super) fn cancel_tracking_trigger_if_matching(path: &str) {
        let matches = TRACK_TRIGGER_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|st| paths_refer_same(&st.path, path))
            .unwrap_or(false);
        if matches {
            TRACK_CANCEL_GENERATION.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub(super) fn should_trigger_shield_patrol(
        stage: TrackTriggerStage,
        stage_elapsed: Duration,
        daemon_alive: bool,
        daemon_starting: bool,
        has_active_cli: bool,
        seen_anywhere: bool,
    ) -> bool {
        if seen_anywhere {
            return match stage {
                TrackTriggerStage::PreparingDaemon => true,
                TrackTriggerStage::InvokingCli => has_active_cli || !daemon_alive || daemon_starting,
                TrackTriggerStage::Finalizing => stage_elapsed < TRACK_FINALIZING_SHIELD_GRACE,
            };
        }

        match stage {
            TrackTriggerStage::PreparingDaemon => {
                if !daemon_alive || daemon_starting {
                    return true;
                }
                stage_elapsed < TRACK_PREPARING_DAEMON_SHIELD_GRACE
            }
            TrackTriggerStage::InvokingCli => {
                if has_active_cli || !daemon_alive || daemon_starting {
                    return true;
                }
                stage_elapsed < Duration::from_secs(10)
            }
            TrackTriggerStage::Finalizing => stage_elapsed < TRACK_FINALIZING_SHIELD_GRACE,
        }
    }

    pub(super) fn is_effective_track_trigger_active(
        daemon_alive: bool,
        daemon_starting: bool,
        config_paths: &[String],
        daemon_projs: &[GortexProjectInfo],
        store_repos: &[GortexStoreRepoEntry],
    ) -> bool {
        let snapshot = TRACK_TRIGGER_STATE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(state) = snapshot else {
            return false;
        };
        let seen_anywhere = path_list_contains(config_paths, &state.path)
            || daemon_projs
                .iter()
                .any(|p| paths_refer_same(&p.path, &state.path))
            || store_repos
                .iter()
                .any(|r| paths_refer_same(&r.path, &state.path));
        let has_active_cli = ACTIVE_TRACK_CLI_COUNT.load(Ordering::SeqCst) > 0;
        Self::should_trigger_shield_patrol(
            state.stage,
            state.stage_started_at.elapsed(),
            daemon_alive,
            daemon_starting,
            has_active_cli,
            seen_anywhere,
        )
    }

    pub(super) fn is_pre_admission_pending_only(
        target_path: &str,
        tracked_details: &[GortexProjectInfo],
        pending_tasks: &[GortexPendingTask],
    ) -> bool {
        let has_pending = pending_tasks
            .iter()
            .any(|t| t.action == "tracking" && paths_refer_same(&t.path, target_path));
        if !has_pending {
            return false;
        }
        let accepted = tracked_details
            .iter()
            .filter(|p| paths_refer_same(&p.path, target_path))
            .any(|p| p.in_config || p.in_daemon);
        !accepted
    }

    pub(super) fn is_project_info_indexing(
        proj: &GortexProjectInfo,
        pending_tasks: &[GortexPendingTask],
    ) -> bool {
        if proj.status == "indexing" {
            return true;
        }
        let is_pending_tracking = pending_tasks
            .iter()
            .any(|t| t.action == "tracking" && paths_refer_same(&t.path, &proj.path));
        is_pending_tracking
            && !matches!(
                proj.status.as_str(),
                "ready"
                    | "degraded"
                    | "empty"
                    | "stopped"
                    | "starting"
                    | "failed"
                    | "collision"
                    | "missing"
                    | "unknown"
            )
    }

    pub(super) fn find_blocking_indexing_project_in(
        tracked_details: &[GortexProjectInfo],
        pending_tasks: &[GortexPendingTask],
    ) -> Option<String> {
        if let Some(proj) = tracked_details
            .iter()
            .find(|p| Self::is_project_info_indexing(p, pending_tasks))
        {
            return Some(proj.path.clone());
        }
        pending_tasks
            .iter()
            .find(|t| {
                t.action == "tracking"
                    && !tracked_details
                        .iter()
                        .any(|p| paths_refer_same(&p.path, &t.path))
            })
            .map(|t| t.path.clone())
    }

    pub(super) fn is_target_indexing_in(
        target_path: &str,
        tracked_details: &[GortexProjectInfo],
        pending_tasks: &[GortexPendingTask],
    ) -> bool {
        if let Some(proj) = tracked_details
            .iter()
            .find(|p| paths_refer_same(&p.path, target_path))
        {
            return Self::is_project_info_indexing(proj, pending_tasks);
        }
        pending_tasks
            .iter()
            .any(|t| t.action == "tracking" && paths_refer_same(&t.path, target_path))
    }

    pub(super) fn merge_pending_tracking_into_details(
        tracked_details: &mut Vec<GortexProjectInfo>,
        pending_tasks: &[GortexPendingTask],
        config_paths: &[String],
        daemon_active_or_starting: bool,
    ) {
        let allow_indexing_override =
            daemon_active_or_starting || Self::is_track_trigger_running();
        for task in pending_tasks {
            if task.action == "tracking" {
                if let Some(existing) = tracked_details
                    .iter_mut()
                    .find(|d| paths_refer_same(&d.path, &task.path))
                {
                    existing.tracked = true;
                    existing.is_external = false;
                    if existing.status == "unindexed"
                        || (matches!(existing.status.as_str(), "stopped" | "starting")
                            && allow_indexing_override)
                    {
                        existing.status = "indexing".to_string();
                    }
                } else {
                    tracked_details.push(GortexProjectInfo {
                        path: task.path.clone(),
                        name: project_display_name(&task.path),
                        status: if allow_indexing_override {
                            "indexing".to_string()
                        } else {
                            "stopped".to_string()
                        },
                        is_external: false,
                        tracked: true,
                        in_config: path_list_contains(config_paths, &task.path),
                        in_daemon: false,
                        ..Default::default()
                    });
                }
            }
        }
        tracked_details.sort_by_key(|a| a.path.to_lowercase());
    }

    fn snapshot_live_tracking_context(
        force_fresh_daemon: bool,
    ) -> (Vec<GortexProjectInfo>, Vec<GortexPendingTask>) {
        // 主程序同级 gortex 目录（不区分大小写）不存在时，直接清空并返回空列表
        if !Self::sibling_gortex_dir_exists() {
            Self::clear_tracked_projects_when_gortex_dir_missing();
            return (Vec::new(), Vec::new());
        }
        let pending_tasks = Self::get_pending_tasks();
        let install_root = Self::get_install_dir();
        let config_path = install_root.join("config").join("gortex").join("config.yaml");
        let config_paths = read_gortex_config_repo_paths(&config_path);
        let local_tracked = Self::get_tracked_projects();
        let active_task = Self::get_active_task();

        let (proc_running, proc_starting, _, _) = Self::get_daemon_detailed_status();
        let any_process_running = !Self::find_non_cli_gortex_pids().is_empty() || proc_running || proc_starting;
        let exe_path = Self::get_executable_path();
        let managed_installed = Self::get_managed_executable_path().is_some();

        let (daemon_projs, daemon_alive) =
            if managed_installed && (any_process_running || proc_running || proc_starting) {
                if let Some(probe) = Self::query_daemon_probe_fast(&install_root) {
                    (Self::project_infos_from_probe(probe), true)
                } else if proc_starting {
                    (Vec::new(), false)
                } else {
                    if force_fresh_daemon {
                        Self::clear_tracked_status_cache();
                    }
                    let (projs, _health, alive, _pid) =
                        Self::query_daemon_tracked_details(&exe_path.to_string_lossy());
                    (projs, alive)
                }
            } else {
                (Vec::new(), false)
            };

        let mut tracked_details = build_gortex_project_infos(
            daemon_projs,
            &config_paths,
            &local_tracked,
            daemon_alive,
            proc_starting,
            active_task.as_ref(),
        );
        Self::merge_pending_tracking_into_details(
            &mut tracked_details,
            &pending_tasks,
            &config_paths,
            daemon_alive || proc_starting,
        );
        (tracked_details, pending_tasks)
    }

    pub fn has_pending_tasks() -> bool {
        let lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
        !lock.is_empty()
    }

    pub fn is_path_pending_action(path: &str, action: &str) -> bool {
        let lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
        lock.iter()
            .any(|t| t.action == action && paths_refer_same(&t.path, path))
    }

    pub fn mark_untrack_suppressed(keys: &[String], ttl: Duration) {
        let deadline = Instant::now() + ttl;
        let now = Instant::now();
        let mut lock = RECENT_UNTRACK_SUPPRESS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let map = lock.get_or_insert_with(HashMap::new);
        map.retain(|_, exp| *exp > now);
        for key in keys {
            let clean = clean_path_str(key);
            if !clean.is_empty() {
                map.insert(clean.to_ascii_lowercase(), deadline);
            }
        }
    }

    pub fn clear_untrack_suppress(path: &str) {
        let mut lock = RECENT_UNTRACK_SUPPRESS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut map) = *lock {
            map.retain(|k, _| !paths_refer_same(k, path));
        }
    }

    pub fn is_untrack_suppressed(path: &str) -> bool {
        if Self::is_path_pending_action(path, "untracking") {
            return true;
        }
        let now = Instant::now();
        let mut lock = RECENT_UNTRACK_SUPPRESS
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut map) = *lock {
            map.retain(|_, exp| *exp > now);
            return map.keys().any(|k| paths_refer_same(k, path));
        }
        false
    }

    pub fn active_untrack_suppress_keys() -> Vec<String> {
        let now = Instant::now();
        let mut keys = Vec::new();
        {
            let mut lock = RECENT_UNTRACK_SUPPRESS
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut map) = *lock {
                map.retain(|_, exp| *exp > now);
                keys.extend(map.keys().cloned());
            }
        }
        {
            let lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
            for t in lock.iter() {
                if t.action == "untracking" && !path_list_contains(&keys, &t.path) {
                    keys.push(t.path.clone());
                }
            }
        }
        keys
    }

    pub fn set_task_notice(msg: Option<String>) {
        let mut lock = TASK_NOTICE.lock().unwrap_or_else(|e| e.into_inner());
        *lock = msg.map(|m| (m, Instant::now() + Duration::from_secs(20)));
    }

    pub fn get_task_notice() -> Option<String> {
        let now = Instant::now();
        let mut lock = TASK_NOTICE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ref msg, exp)) = *lock {
            if exp > now {
                return Some(msg.clone());
            }
            *lock = None;
        }
        None
    }

    pub fn set_active_task(path: &str, action: &str) {
        let mut lock = ACTIVE_TASK.lock().unwrap();
        *lock = Some(GortexActiveTask {
            path: clean_path_str(path),
            action: action.to_string(),
        });
    }

    pub fn clear_active_task() {
        let mut lock = ACTIVE_TASK.lock().unwrap();
        *lock = None;
    }

    pub fn get_active_task() -> Option<GortexActiveTask> {
        let lock = ACTIVE_TASK.lock().unwrap();
        lock.clone()
    }

    pub fn get_status() -> GortexStatusResponse {
        Self::get_status_inner(false)
    }

    pub fn get_status_fresh() -> GortexStatusResponse {
        Self::get_status_inner(true)
    }

    pub fn managed_bin_dir() -> PathBuf {
        Self::get_install_dir().join("bin")
    }

    pub fn get_user_path_status(force_refresh: bool) -> bool {
        if !force_refresh {
            let lock = CACHED_USER_PATH.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(val) = *lock {
                return val;
            }
        }
        let (present, _) = query_gortex_user_path_status(&Self::managed_bin_dir());
        let mut lock = CACHED_USER_PATH.lock().unwrap_or_else(|e| e.into_inner());
        *lock = Some(present);
        present
    }

    pub fn set_cached_user_path_status(present: bool) {
        let mut lock = CACHED_USER_PATH.lock().unwrap_or_else(|e| e.into_inner());
        *lock = Some(present);
    }

    pub(super) fn detect_user_path_patrol_change(prev: Option<bool>, current: bool) -> bool {
        matches!(prev, Some(old) if old != current)
    }

    pub fn patrol_user_path_once() -> bool {
        let (current, _) = query_gortex_user_path_status(&Self::managed_bin_dir());
        let mut lock = CACHED_USER_PATH.lock().unwrap_or_else(|e| e.into_inner());
        let changed = Self::detect_user_path_patrol_change(*lock, current);
        *lock = Some(current);
        changed
    }

    fn get_status_inner(force_user_path_refresh: bool) -> GortexStatusResponse {
        let install_root = Self::get_install_dir();
        let managed_root_exists = Self::sibling_gortex_dir_exists();
        let exe_path = Self::get_executable_path();
        let managed_path = Self::get_managed_executable_path();
        let managed_installed = managed_path.is_some();
        let installed = exe_path.is_file();
        let is_installing = *INSTALLING.lock().unwrap();

        let (proc_running, proc_starting, process_id, startup_phase) = Self::get_daemon_detailed_status();
        let all_gortex_pids = Self::find_non_cli_gortex_pids();
        let gortex_process_count = all_gortex_pids.len();
        let any_process_running = !all_gortex_pids.is_empty() || proc_running || proc_starting;
        let unmanaged_process_running = any_process_running && !managed_installed;

        let version = if installed && !is_installing {
            Self::query_version(&exe_path)
        } else {
            String::new()
        };

        let user_path = Self::get_user_path_status(force_user_path_refresh);
        let system_path = false;

        // Platform Availability
        let codex_available = gortex_agent_available("codex");
        let claude_available = gortex_agent_available("claude");
        let cursor_available = gortex_agent_available("cursor");
        let copilot_available = gortex_agent_available("copilot");
        let opencode_available = gortex_agent_available("opencode");
        let antigravity_available = gortex_agent_available("antigravity");
        let gemini_available = gortex_agent_available("gemini");

        let managed_exe_str = managed_installed.then(|| exe_path.to_string_lossy().to_string());

        // Platform MCP Configured (JSONC/TOML structural check + runtime path alignment)
        let check_json_mcp = |agent: &str, root_key: &str| -> (bool, bool) {
            if let Some(p) = gortex_config_path(agent) {
                if p.is_file() {
                    if let Ok(c) = fs::read_to_string(&p) {
                        if let Ok(parsed) = parse_jsonc_value(&c) {
                            if let Some(entry) = parsed.get(root_key).and_then(|s| s.get("gortex")) {
                                let ok = mcp_entry_matches_expected_runtime(
                                    entry,
                                    agent == "opencode",
                                    Some(&install_root),
                                    managed_exe_str.as_deref(),
                                );
                                return (true, ok);
                            }
                        }
                    }
                }
            }
            (false, false)
        };

        let codex_file = gortex_config_path("codex");
        let codex_content = codex_file
            .as_ref()
            .filter(|p| p.is_file())
            .and_then(|p| fs::read_to_string(p).ok());
        let (codex_configured, codex_complete) = if let Some(ref s) = codex_content {
            let (block, _) = extract_codex_gortex_section(s);
            let parsed = block.as_deref().and_then(parse_codex_gortex_section_to_json);
            let configured = block.is_some();
            let complete = parsed
                .as_ref()
                .map(|entry| {
                    mcp_entry_matches_expected_runtime(
                        entry,
                        false,
                        Some(&install_root),
                        managed_exe_str.as_deref(),
                    )
                })
                .unwrap_or(false);
            (configured, complete)
        } else {
            (false, false)
        };

        let (claude_configured, claude_complete) = check_json_mcp("claude", "mcpServers");
        let (cursor_configured, cursor_complete) = check_json_mcp("cursor", "mcpServers");
        let (copilot_configured, copilot_complete) = check_json_mcp("copilot", "mcpServers");
        let (opencode_configured, opencode_complete) = check_json_mcp("opencode", "mcp");
        let (antigravity_configured, antigravity_complete) = check_json_mcp("antigravity", "mcpServers");
        let (gemini_configured, gemini_complete) = check_json_mcp("gemini", "mcpServers");

        // Hooks: Gortex 工具已全面脱钩 Hook，不再配置或探测 Hook，固定返回 false
        let codex_hook = false;
        let codex_hook_complete = false;

        let claude_hook = false;
        let claude_hook_complete = false;

        let copilot_hook = false;
        let copilot_hook_complete = false;

        let opencode_hook = false;
        let opencode_hook_complete = false;

        let antigravity_hook = false;
        let antigravity_hook_complete = false;

        let gemini_hook = false;
        let gemini_hook_complete = false;

        let trust_info = query_codex_trust_status(&exe_path.to_string_lossy());

        // 双向对账与实时 Daemon 状态探测
        let (daemon_projs, detected_health, daemon_alive, daemon_pid_opt) = if installed {
            if !any_process_running && !proc_running && !proc_starting {
                // 没有任何 Gortex 进程存在，明确为已停止，直接返回 stopped，清除缓存并避免无效探针与误报
                Self::clear_tracked_status_cache();
                (Vec::new(), "stopped".to_string(), false, None)
            } else if proc_starting && Self::query_daemon_probe_fast(&install_root).is_none() {
                // daemon 正处于 opening_store / migrating / starting 阶段且 socket 尚未监听：
                // 跳过 `gortex daemon status` CLI 探针，防止在数据库迁移期间触发失联误判与锁竞争
                Self::clear_tracked_status_cache();
                (
                    Vec::new(),
                    startup_phase
                        .clone()
                        .unwrap_or_else(|| "starting".to_string()),
                    false,
                    process_id,
                )
            } else {
                Self::query_daemon_tracked_details(&exe_path.to_string_lossy())
            }
        } else {
            (Vec::new(), "not_installed".to_string(), false, None)
        };

        // 真实运行状态判定：严格结合操作系统进程事实与通信探针
        let effective_pid = daemon_pid_opt.or(process_id);
        let (running, starting, daemon_health, takeover_state) = if daemon_alive {
            let state = if daemon_pid_opt.is_some() && process_id != daemon_pid_opt {
                "managed_adopted".to_string()
            } else {
                "managed_running".to_string()
            };
            (true, false, detected_health, Some(state))
        } else if proc_starting {
            (false, true, startup_phase.clone().unwrap_or_else(|| "starting".to_string()), Some("starting".to_string()))
        } else if any_process_running || proc_running {
            // 进程在但无法通过 status 响应，判定为未响应或占用冲突
            (false, false, "unresponsive".to_string(), Some("conflict_unresponsive".to_string()))
        } else {
            (false, false, "stopped".to_string(), Some("none".to_string()))
        };

        let mcp_client_count = if running {
            all_gortex_pids.iter().filter(|&&p| Some(p) != effective_pid).count()
        } else {
            0
        };

        let (mut tracked_details, active_task, pending_tasks) = if !managed_root_exists {
            // 用户手动删除主程序同级 gortex 目录（不区分大小写）时，
            // 清空 config/config.yaml 中的 gortex_tracked_projects 并返回空的 UI track 列表；
            // 已注册的全局/项目 MCP 与用户 PATH 在此场景下不做处理。
            Self::clear_tracked_projects_when_gortex_dir_missing();
            (Vec::new(), None, Vec::new())
        } else {
            let config_path = install_root.join("config").join("gortex").join("config.yaml");
            let config_paths = read_gortex_config_repo_paths(&config_path);
            let local_tracked = Self::get_tracked_projects();
            let active_task = Self::get_active_task();
            let pending_tasks = Self::get_pending_tasks();
            let mut details = build_gortex_project_infos(
                daemon_projs,
                &config_paths,
                &local_tracked,
                running,
                starting,
                active_task.as_ref(),
            );
            Self::merge_pending_tracking_into_details(
                &mut details,
                &pending_tasks,
                &config_paths,
                running || starting,
            );
            (details, active_task, pending_tasks)
        };
        let task_notice = Self::get_task_notice();
        let tracked_projects: Vec<String> = tracked_details.iter().map(|d| d.path.clone()).collect();

        let app_cfg = Self::read_app_config();
        let codex_enabled = app_cfg.is_platform_mcp_enabled("codex");
        let claude_enabled = app_cfg.is_platform_mcp_enabled("claude");
        let cursor_enabled = app_cfg.is_platform_mcp_enabled("cursor");
        let copilot_enabled = app_cfg.is_platform_mcp_enabled("copilot");
        let opencode_enabled = app_cfg.is_platform_mcp_enabled("opencode");
        let antigravity_enabled = app_cfg.is_platform_mcp_enabled("antigravity");
        let gemini_enabled = app_cfg.is_platform_mcp_enabled("gemini");
        let enabled_platform_count = GORTEX_AGENTS
            .iter()
            .filter(|&&a| app_cfg.is_platform_mcp_enabled(a))
            .count();

        let prompt_language = PromptLanguage::parse(&app_cfg.gortex_prompt_language);
        let enabled_prompt_docs = enabled_gortex_prompt_doc_set(&app_cfg);
        // [Filename-sync review warning] UI switch labels follow `prompt_language.rs` mappings.
        let prompt_doc_switches: Vec<GortexPromptDocOption> = PROMPT_DOC_KEYS
            .iter()
            .filter_map(|&key| {
                let localized = prompt_doc_filename(prompt_language, key)?;
                Some(GortexPromptDocOption {
                    name: localized.to_string(),
                    enabled: doc_enabled_by_key(&enabled_prompt_docs, key),
                })
            })
            .collect();

        let mut per_project_statuses = Vec::new();
        let mut project_prompt_ready_count = 0usize;
        let mut project_prompt_total_count = 0usize;
        let mut gortex_dir_ready_count = 0usize;
        let mut enabled_project_count = 0usize;
        let mut detected_project_mcp_projects = Vec::new();

        for proj in &mut tracked_details {
            let st = inspect_project_gortex_status_with_prompt_docs(
                &proj.path,
                Some(&install_root),
                managed_exe_str.as_deref(),
                Some(&enabled_prompt_docs),
            );
            proj.project_mcp_enabled = app_cfg.is_project_mcp_enabled(&proj.path);
            proj.project_dir_exists = st.project_dir_exists;
            proj.gortex_dir_exists = st.gortex_dir_exists;
            proj.prompt_configured = st.prompt_configured;
            proj.prompt_complete = st.prompt_complete;
            proj.prompt_file_count = st.prompt_file_count;
            proj.project_mcp_configured = st.project_mcp_configured;
            proj.project_mcp_complete = st.project_mcp_complete;
            proj.project_mcp_agents = st.project_mcp_agents.clone();

            if proj.tracked && st.project_dir_exists {
                project_prompt_total_count += 1;
                if proj.project_mcp_enabled {
                    enabled_project_count += 1;
                }
                if st.gortex_dir_exists {
                    gortex_dir_ready_count += 1;
                }
                if st.prompt_complete {
                    project_prompt_ready_count += 1;
                }
                per_project_statuses.push(st);
            }
            if proj.project_mcp_configured {
                detected_project_mcp_projects.push(proj.path.clone());
            }
        }

        if tracked_details.iter().any(|proj| {
            (proj.in_daemon && proj.status == "indexing")
                || (proj.status == "indexing"
                    && !super::reconcile::is_settled_steady_path(&proj.path))
                || (running
                    && proj.is_external
                    && proj.tracked
                    && proj.project_dir_exists
                    && !Self::is_untrack_suppressed(&proj.path)
                    && matches!(proj.status.as_str(), "ready" | "empty")
                    && !super::reconcile::is_settled_steady_path(&proj.path))
        }) {
            Self::set_reconcile_followup_needed(true);
        }

        let expected_prompt_block = normalize_gortex_line_endings(&gortex_prompt_block(
            &gortex_builtin_prompt_body_for_docs(Some(&enabled_prompt_docs)),
        ))
        .trim()
        .to_string();

        let check_global_prompt = |agent: &str| -> (bool, bool) {
            let paths = gortex_prompt_paths(agent);
            if paths.is_empty() {
                return (false, false);
            }
            let mut any_present = false;
            let mut all_complete = true;
            for p in paths {
                let mut present = false;
                let mut complete = false;
                if p.is_file() {
                    if let Ok(data) = fs::read(&p) {
                        if let Some(block) = gortex_marked_block(&data) {
                            present = true;
                            complete =
                                prompt_block_matches_head_tail(&block, &expected_prompt_block);
                        }
                    }
                }
                if present {
                    any_present = true;
                }
                if !complete {
                    all_complete = false;
                }
            }
            (any_present, any_present && all_complete)
        };

        let (codex_prompt, codex_prompt_complete) = check_global_prompt("codex");
        let (claude_prompt, claude_prompt_complete) = check_global_prompt("claude");
        let (copilot_prompt, copilot_prompt_complete) = check_global_prompt("copilot");
        let (opencode_prompt, opencode_prompt_complete) = check_global_prompt("opencode");
        let (shared_gemini_prompt, shared_gemini_prompt_complete) = check_global_prompt("gemini");
        // Antigravity 与 Gemini CLI 共用 ~/.gemini/GEMINI.md：仅一方启用或注册时不误报另一方“已写入”，两者都未启用/注册时仍允许清理残留
        let ag_active = antigravity_enabled || antigravity_configured;
        let gem_active = gemini_enabled || gemini_configured;
        let (antigravity_prompt, antigravity_prompt_complete) =
            if ag_active || !gem_active {
                (shared_gemini_prompt, shared_gemini_prompt_complete)
            } else {
                (false, false)
            };
        let (gemini_prompt, gemini_prompt_complete) =
            if gem_active || !ag_active {
                (shared_gemini_prompt, shared_gemini_prompt_complete)
            } else {
                (false, false)
            };

        // Cursor 没有全局规则文件，继续以已追踪项目的 .cursor/rules/gortex-workflow.mdc 判定
        let (cursor_prompt, cursor_prompt_complete) = if per_project_statuses.is_empty() {
            (false, false)
        } else {
            let mut any_present = false;
            let mut all_complete = true;
            for st in &per_project_statuses {
                let (present, complete) = st
                    .rule_status_by_agent
                    .get("cursor")
                    .copied()
                    .unwrap_or((false, false));
                if present {
                    any_present = true;
                }
                if !complete {
                    all_complete = false;
                }
            }
            (any_present, any_present && all_complete)
        };

        let ownership = read_gortex_ownership(&install_root).unwrap_or_default();
        let mut project_mcp_projects = gortex_project_mcp_projects_from_ownership(&ownership);
        for p in detected_project_mcp_projects {
            if !project_mcp_projects.iter().any(|existing| paths_refer_same(existing, &p)) {
                project_mcp_projects.push(p);
            }
        }
        project_mcp_projects.sort();
        let mcp_enabled = app_cfg.is_gortex_mcp_enabled();
        let patrol_active = app_cfg.has_any_patrol_target();
        let project_mcp_enabled = mcp_enabled || enabled_project_count > 0;
        let legacy_global_prompt_present = has_legacy_global_prompt_artifacts(&install_root);
        let any_project_yaml_present = tracked_details
            .iter()
            .any(|p| p.tracked && Path::new(&p.path).join(".gortex.yaml").is_file());
        let has_mcp_artifacts = codex_configured || claude_configured || cursor_configured || copilot_configured
            || opencode_configured || antigravity_configured || gemini_configured
            || codex_prompt || claude_prompt || cursor_prompt || copilot_prompt || opencode_prompt || antigravity_prompt || gemini_prompt
            || gortex_dir_ready_count > 0 || !project_mcp_projects.is_empty() || any_project_yaml_present
            || legacy_global_prompt_present || !ownership.platforms.is_empty()
            || !ownership.project_mcp.is_empty() || !ownership.project_prompts.is_empty() || !ownership.artifacts.is_empty();

        let integration_present = has_mcp_artifacts || mcp_enabled || patrol_active || user_path || !tracked_projects.is_empty();

        let activation_state = if running {
            "running".to_string()
        } else if starting {
            "starting".to_string()
        } else if daemon_health == "unresponsive" {
            "conflict".to_string()
        } else if managed_installed {
            "installed_stopped".to_string()
        } else {
            "not_installed".to_string()
        };

        let message = if running {
            if takeover_state.as_deref() == Some("managed_adopted") {
                format!("Gortex daemon 正在运行，已自动受管接管 (PID: {:?})。", effective_pid)
            } else {
                "Gortex daemon 正在运行。".to_string()
            }
        } else if starting {
            match startup_phase.as_deref() {
                Some("migrating") => "Gortex daemon 正在迁移与优化数据库，请稍候...".to_string(),
                Some("opening_store") => "Gortex daemon 正在打开并校验数据存储，请稍候...".to_string(),
                _ => "Gortex daemon 正在启动准备中，请稍候...".to_string(),
            }
        } else if daemon_health == "unresponsive" {
            format!("检测到残留的 Gortex 进程未响应或已被占用 (PID: {:?})，建议点击“重置接管”以释放存储锁并恢复服务。", effective_pid)
        } else if managed_installed {
            "Gortex 已安装，daemon 处于停止状态。".to_string()
        } else if any_process_running {
            "检测到未受管 Gortex 进程；仅用于检测，请先安装受管版本。".to_string()
        } else {
            "未检测到受管 Gortex；请先安装受管版本。".to_string()
        };

        let background_busy = running
            && (daemon_health == "indexing"
                || tracked_details
                    .iter()
                    .any(|p| p.rebuilding || p.background_busy || p.status == "indexing"));

        let default_project = std::env::current_dir()
            .map(|d| clean_path_str(&d.to_string_lossy()))
            .unwrap_or_default();

        GortexStatusResponse {
            path: exe_path.to_string_lossy().to_string(),
            managed_root: install_root.to_string_lossy().to_string(),
            managed_root_exists,
            version,
            installed,
            managed_installed,
            installing: is_installing,
            running,
            starting,
            startup_phase,
            any_process_running,
            unmanaged_process_running,
            process_id: effective_pid,
            activation_state,

            codex_available,
            codex_configured,
            codex_complete,
            codex_enabled,
            claude_available,
            claude_configured,
            claude_complete,
            claude_enabled,
            cursor_available,
            cursor_configured,
            cursor_complete,
            cursor_enabled,
            copilot_available,
            copilot_configured,
            copilot_complete,
            copilot_enabled,
            opencode_available,
            opencode_configured,
            opencode_complete,
            opencode_enabled,
            antigravity_available,
            antigravity_configured,
            antigravity_complete,
            antigravity_enabled,
            gemini_available,
            gemini_configured,
            gemini_complete,
            gemini_enabled,

            codex_prompt,
            codex_prompt_complete,
            claude_prompt,
            claude_prompt_complete,
            cursor_prompt,
            cursor_prompt_complete,
            copilot_prompt,
            copilot_prompt_complete,
            opencode_prompt,
            opencode_prompt_complete,
            antigravity_prompt,
            antigravity_prompt_complete,
            gemini_prompt,
            gemini_prompt_complete,

            codex_hook,
            codex_hook_complete,
            claude_hook,
            claude_hook_complete,
            copilot_hook,
            copilot_hook_complete,
            opencode_hook,
            opencode_hook_complete,
            antigravity_hook,
            antigravity_hook_complete,
            gemini_hook,
            gemini_hook_complete,

            user_path,
            system_path,
            codex_trust_status: Some(trust_info.status),
            codex_trust_required: trust_info.required,
            codex_trust_notice: Some(trust_info.notice),
            codex_trust_steps: Some(trust_info.steps),

            tracked_projects,
            tracked_details: Some(tracked_details),
            daemon_health: Some(daemon_health),
            project_mcp_enabled,
            mcp_enabled,
            patrol_active,
            enabled_platform_count,
            enabled_project_count,
            has_mcp_artifacts,
            project_mcp_projects: Some(project_mcp_projects),
            project_prompt_ready_count,
            project_prompt_total_count,
            gortex_dir_ready_count,
            prompt_doc_switches,
            prompt_language: app_cfg.gortex_prompt_language.clone(),
            legacy_global_prompt_present,
            default_project,
            integration_present,
            active_task,
            pending_tasks,
            task_notice,
            message,
            takeover_state,
            mcp_client_count,
            gortex_process_count,
            background_busy,
        }
    }

    pub fn stop_all_processes(timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            invalidate_process_cache();
            if !is_process_running(GORTEX_EXECUTABLE_NAME) {
                break;
            }
            let _ = crate::common::process::kill_process_by_name(GORTEX_EXECUTABLE_NAME);
            if Instant::now() >= deadline {
                invalidate_process_cache();
                if is_process_running(GORTEX_EXECUTABLE_NAME) {
                    return Err("部分 Gortex 进程仍未退出".to_string());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    /// 卸载阶段强制杀死全部 Gortex 相关进程：
    /// 不区分进程启动路径或是否属于本项目，强制结束系统内所有 `gortex-bridge` 桥接进程与全部 `gortex.exe` 进程；
    /// 先杀桥接进程再杀 `gortex.exe`，避免桥接进程断线重拉新 daemon 或继续占用目录文件句柄。
    pub fn force_kill_all_gortex_processes_for_uninstall(timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            // 1. 强制终止系统内全部 gortex-bridge 桥接进程（无论是否由本项目启动，排除当前管理端主进程自身）
            for pid in find_all_gortex_bridge_pids() {
                let _ = crate::common::process::kill_process_by_pid(pid);
            }

            // 2. 强制终止系统内全部 gortex.exe 进程（不管是否属于本项目同级目录）
            invalidate_process_cache();
            if is_process_running(GORTEX_EXECUTABLE_NAME) {
                let _ = crate::common::process::kill_process_by_name(GORTEX_EXECUTABLE_NAME);
            }

            invalidate_process_cache();
            let remaining_gortex = is_process_running(GORTEX_EXECUTABLE_NAME);
            let remaining_bridges = !find_all_gortex_bridge_pids().is_empty();
            if !remaining_gortex && !remaining_bridges {
                return Ok(());
            }

            if Instant::now() >= deadline {
                return Err("部分 gortex.exe 或 gortex-bridge 进程仍未退出".to_string());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    pub async fn fetch_releases(
        page: usize,
        proxy_url: Option<&str>,
    ) -> Result<GortexReleaseListResponse, String> {
        let releases = fetch_github_releases(GORTEX_REPO, page, 5, proxy_url).await?;
        let options = releases
            .into_iter()
            .filter(|r| !r.tag_name.trim().is_empty())
            .map(|rel| {
                let asset = rel.assets.iter()
                    .find(|a| std::env::consts::ARCH == "x86_64" && a.name == GORTEX_WINDOWS_ASSET_NAME)
                    .filter(|_| rel.assets.iter().any(|a| a.name == "checksums.txt"));
                let (available, asset_name) = match asset {
                    Some(a) => (true, a.name.clone()),
                    None => (false, String::new()),
                };

                GortexReleaseOption {
                    tag_name: rel.tag_name,
                    name: rel.name.unwrap_or_default(),
                    published_at: rel.published_at.unwrap_or_default(),
                    prerelease: rel.prerelease.unwrap_or(false),
                    available,
                    asset_name,
                }
            })
            .collect();

        Ok(GortexReleaseListResponse {
            releases: options,
            page,
            per_page: 5,
            has_more: true,
        })
    }

    pub async fn install(tag_name: Option<String>, proxy_url: Option<&str>) -> Result<(), String> {
        {
            let mut lock = INSTALLING.lock().unwrap();
            if *lock {
                return Err("Gortex 正在安装中，请等待当前任务完成".to_string());
            }
            *lock = true;
        }

        let res = Self::install_inner(tag_name, proxy_url).await;
        let mut lock = INSTALLING.lock().unwrap();
        *lock = false;
        res
    }

    async fn install_inner(tag_name: Option<String>, proxy_url: Option<&str>) -> Result<(), String> {
        if std::env::consts::ARCH != "x86_64" {
            return Err("当前架构没有可用的 Gortex Windows 安装包".to_string());
        }

        let install_root = Self::get_install_dir();
        let bin_dir = install_root.join("bin");

        let releases = fetch_github_releases(GORTEX_REPO, 1, 10, proxy_url).await?;
        let target_release = if let Some(tag) = &tag_name {
            releases.into_iter().find(|r| r.tag_name == *tag)
        } else {
            releases.into_iter().next()
        }.ok_or_else(|| "未找到匹配的 Gortex 发布版本".to_string())?;

        let zip_asset = target_release
            .assets
            .iter()
            .find(|a| a.name == GORTEX_WINDOWS_ASSET_NAME)
            .ok_or_else(|| format!("版本 {} 没有 Windows 安装包 {}", target_release.tag_name, GORTEX_WINDOWS_ASSET_NAME))?;

        let checksum_asset = target_release
            .assets
            .iter()
            .find(|a| a.name == "checksums.txt")
            .ok_or_else(|| format!("版本 {} 缺少 checksums.txt，无法校验 Gortex 安装包", target_release.tag_name))?;

        let _ = crate::common::tls::ensure_rustls_provider();
        let client = reqwest::Client::builder();
        let client = if let Some(p) = proxy_url {
            client.proxy(reqwest::Proxy::all(p).map_err(|e| format!("代理配置错误: {}", e))?)
        } else {
            client
        };
        let client = client.build().map_err(|e| format!("创建 HTTP 客户端失败: {}", e))?;

        // 1. Download and validate the checksum manifest.
        let checksum_text = client
            .get(&checksum_asset.browser_download_url)
            .header("User-Agent", "code-Manager-rust")
            .send()
            .await
            .map_err(|e| format!("下载 Gortex 校验文件失败: {}", e))?
            .error_for_status()
            .map_err(|e| format!("下载 Gortex 校验文件失败: {}", e))?
            .text()
            .await
            .map_err(|e| format!("读取 Gortex 校验文件失败: {}", e))?;
        let expected_hash = parse_sha256_manifest(&checksum_text, &zip_asset.name)
            .map_err(|e| format!("Gortex 校验文件无效: {}", e))?;

        // 2. 在主程序同级 temp 目录创建临时下载与解压工作区（离开作用域自动清理，不留任何临时残留）
        let temp_guard = ScopedTempWorkDir::new_in_runtime_temp("gortex")?;
        let temp_zip = temp_guard.path().join("gortex.zip");
        info!("Downloading Gortex ZIP from {}", zip_asset.browser_download_url);

        let zip_resp = client
            .get(&zip_asset.browser_download_url)
            .header("User-Agent", "code-Manager-rust")
            .send()
            .await
            .map_err(|e| format!("下载 Gortex ZIP 失败: {}", e))?
            .error_for_status()
            .map_err(|e| format!("下载 Gortex ZIP 失败: {}", e))?;

        let zip_bytes = zip_resp.bytes().await.map_err(|e| format!("读取 Gortex ZIP 数据失败: {}", e))?;
        let mut hasher = Sha256::new();
        hasher.update(&zip_bytes);
        let actual_hash = hex::encode(hasher.finalize());
        if !actual_hash.eq_ignore_ascii_case(&expected_hash) {
            return Err(format!("Gortex 安装包 SHA-256 校验失败: 期望 {}, 实际 {}", expected_hash, actual_hash));
        }
        info!("Gortex ZIP checksum verification passed.");
        fs::write(&temp_zip, &zip_bytes).map_err(|e| format!("写入临时 ZIP 文件失败: {}", e))?;

        // 3. 解压到主程序同级 temp 内的 staging 目录
        let staging_dir = temp_guard.path().join("staging");
        fs::create_dir_all(&staging_dir).map_err(|e| format!("创建临时解压目录失败: {}", e))?;

        let staged_exe = staging_dir.join(GORTEX_EXECUTABLE_NAME);
        {
            let file = fs::File::open(&temp_zip).map_err(|e| format!("打开临时 ZIP 失败: {}", e))?;
            let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 Gortex ZIP 失败: {}", e))?;

            let mut found_exe = false;
            for i in 0..archive.len() {
                let mut entry = archive.by_index(i).map_err(|e| format!("读取 ZIP 条目失败: {}", e))?;
                let name = entry.name().to_string();
                if name.ends_with(GORTEX_EXECUTABLE_NAME) {
                    let mut out_file = fs::File::create(&staged_exe).map_err(|e| format!("解压 Gortex 可执行文件失败: {}", e))?;
                    std::io::copy(&mut entry, &mut out_file).map_err(|e| format!("写入解压文件失败: {}", e))?;
                    found_exe = true;
                    break;
                }
            }

            if !found_exe || !staged_exe.is_file() {
                return Err("Gortex ZIP 中未找到 gortex.exe".to_string());
            }
        }
        let _ = fs::remove_file(&temp_zip);

        let stop_res = tokio::task::spawn_blocking(|| {
            Self::stop_all_processes(GORTEX_PROCESS_STOP_TIMEOUT)
        })
        .await
        .map_err(|e| format!("停止 Gortex 进程任务异常: {}", e))?;
        if let Err(err) = stop_res {
            return Err(format!("停止 Gortex 进程失败: {}", err));
        }

        // 4. 创建受管目录并以临时备份原子替换可执行文件
        for dir in &[
            &install_root,
            &bin_dir,
            &install_root.join("config"),
            &install_root.join("data"),
            &install_root.join("cache"),
            &install_root.join("run"),
        ] {
            fs::create_dir_all(dir).map_err(|e| format!("创建目录失败 ({}): {}", dir.display(), e))?;
        }

        let target_exe = bin_dir.join(GORTEX_EXECUTABLE_NAME);
        let backup_exe = temp_guard.path().join("gortex-backup.exe");

        if target_exe.is_file() && fs::rename(&target_exe, &backup_exe).is_err() {
            let _ = fs::copy(&target_exe, &backup_exe);
            let _ = fs::remove_file(&target_exe);
        }

        if let Err(rename_err) = fs::rename(&staged_exe, &target_exe) {
            if let Err(copy_err) = fs::copy(&staged_exe, &target_exe) {
                if backup_exe.is_file() && fs::rename(&backup_exe, &target_exe).is_err() {
                    let _ = fs::copy(&backup_exe, &target_exe);
                }
                return Err(format!("替换 Gortex 可执行文件失败 ({}): {}", rename_err, copy_err));
            }
        }

        // 5. Clean up obsolete legacy single-file prompt doc and register user PATH
        cleanup_legacy_global_prompts(&install_root);
        let _ = fs::write(install_root.join(".gortex-version"), &target_release.tag_name);
        let user_path_ok = register_gortex_user_path(&bin_dir).is_ok();
        Self::set_cached_user_path_status(user_path_ok);
        temp_guard.cleanup();

        // 6. Invalidate caches
        {
            let mut lock = CACHED_VERSION.lock().unwrap();
            *lock = None;
        }

        Ok(())
    }

    pub fn clear_runtime_files(install_root: &Path) {
        let run_dir = install_root.join("run");
        let _ = fs::remove_file(run_dir.join("daemon.pid"));
        let _ = fs::remove_file(run_dir.join("daemon.sock"));
        let _ = fs::remove_file(run_dir.join("daemon.state.json"));
    }

    fn cancel_daemon_ready_monitor() {
        DAEMON_MONITOR_GENERATION.fetch_add(1, Ordering::SeqCst);
        DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
    }

    fn daemon_startup_failure_from_state(install_root: &Path) -> Option<String> {
        let state = Self::read_daemon_state()?;
        let phase = state.startup_phase.as_deref().unwrap_or("");
        let err = state.startup_error.as_deref().map(str::trim).unwrap_or("");
        if phase == "failed" || !err.is_empty() {
            let tail = read_daemon_stderr_tail(install_root, 6);
            if !err.is_empty() && !tail.is_empty() {
                Some(format!("{} ({})", err, tail))
            } else if !err.is_empty() {
                Some(err.to_string())
            } else if !tail.is_empty() {
                Some(tail)
            } else {
                Some("daemon 上报启动失败状态".to_string())
            }
        } else {
            None
        }
    }

    pub(super) fn acquire_daemon_start_lock(install_root: &Path) -> Option<DaemonStartLockGuard> {
        let run_dir = install_root.join("run");
        let _ = fs::create_dir_all(&run_dir);
        let lock_path = run_dir.join(".bridge-daemon-start.lock");
        let wait_deadline = Instant::now() + Duration::from_secs(18);

        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(_) => return Some(DaemonStartLockGuard(lock_path)),
                Err(_) => {
                    if let Ok(meta) = fs::metadata(&lock_path) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().unwrap_or_default() > Duration::from_secs(30) {
                                let _ = fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    if Instant::now() >= wait_deadline {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        }
    }

    pub(super) fn wait_for_daemon_bootstrap_signal(install_root: &Path, max_wait: Duration) {
        let deadline = Instant::now() + max_wait;
        while Instant::now() < deadline {
            if Self::query_daemon_probe_fast(install_root).is_some()
                || Self::daemon_startup_failure_from_state(install_root).is_some()
            {
                return;
            }
            if let Some(st) = Self::read_daemon_state_at(install_root) {
                let phase = st.startup_phase.as_deref().unwrap_or("");
                if !phase.is_empty() && st.pid.map(is_pid_alive).unwrap_or(false) {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn spawn_daemon_process(exe: &Path) -> Result<(), String> {
        let install_root = Self::get_install_dir();
        let run_dir = install_root.join("run");
        let _ = fs::create_dir_all(&run_dir);
        DAEMON_STARTUP_GRACE_ACTIVE.store(true, Ordering::SeqCst);
        let mut cmd = new_silent_command(exe);
        cmd.args(["daemon", "start", "--detach"]);
        for (k, v) in Self::get_managed_env_vars(exe) {
            cmd.env(k, v);
        }
        if let Err(e) = cmd.spawn() {
            DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
            return Err(format!("启动 Gortex daemon 失败: {}", e));
        }
        invalidate_process_cache();
        Ok(())
    }

    pub(super) fn is_any_daemon_process_alive() -> bool {
        let install_root = Self::get_install_dir();
        let mut unused_scan = None;
        Self::is_any_daemon_process_alive_throttled(&install_root, &mut unused_scan).unwrap_or(false)
    }

    fn is_any_daemon_process_alive_throttled(
        install_root: &Path,
        last_heavy_scan: &mut Option<Instant>,
    ) -> Option<bool> {
        let state_pid_alive = Self::read_daemon_state_at(install_root)
            .and_then(|s| s.pid)
            .map(is_pid_alive)
            .unwrap_or(false);
        if state_pid_alive {
            return Some(true);
        }
        let file_pid_alive = fs::read_to_string(install_root.join("run").join("daemon.pid"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .filter(|&p| p != 0)
            .map(is_pid_alive)
            .unwrap_or(false);
        if file_pid_alive {
            return Some(true);
        }
        let should_scan = last_heavy_scan
            .map(|t| t.elapsed() >= Duration::from_millis(800))
            .unwrap_or(true);
        if !should_scan {
            return None;
        }
        *last_heavy_scan = Some(Instant::now());
        Some(!Self::find_live_gortex_daemon_pids(install_root).is_empty())
    }

    pub(super) fn advance_daemon_readiness_tick<FProbe, FState, FCli, FAlive, FCancel>(
        state: &mut DaemonReadinessPollState,
        probe_fn: &mut FProbe,
        state_fn: &mut FState,
        cli_alive_fn: &mut FCli,
        proc_alive_fn: &mut FAlive,
        should_cancel: &mut FCancel,
        min_exit_grace: Duration,
    ) -> DaemonReadyTick
    where
        FProbe: FnMut() -> DaemonProbeOutcome,
        FState: FnMut() -> (Option<String>, Option<String>),
        FCli: FnMut() -> bool,
        FAlive: FnMut(&mut Option<Instant>) -> Option<bool>,
        FCancel: FnMut() -> bool,
    {
        let started = *state.wait_started_at.get_or_insert_with(Instant::now);
        if should_cancel() {
            return DaemonReadyTick::Cancelled;
        }

        let mut last_proto_err: Option<String> = None;
        match probe_fn() {
            DaemonProbeOutcome::Ready(_) => return DaemonReadyTick::Ready,
            DaemonProbeOutcome::ProtocolError(err) => {
                state.protocol_err_count = state.protocol_err_count.saturating_add(1);
                last_proto_err = Some(err);
            }
            DaemonProbeOutcome::TransientNotReady(_) => {
                state.protocol_err_count = 0;
            }
        }

        let (phase, failure_msg) = state_fn();
        if let Some(fail_msg) = failure_msg {
            return DaemonReadyTick::Failed(format!("启动 Gortex daemon 失败: {}", fail_msg));
        }

        if state.protocol_err_count >= 3 {
            if cli_alive_fn() {
                return DaemonReadyTick::Ready;
            }
            if phase.as_deref() == Some("serving") {
                return DaemonReadyTick::Failed(format!(
                    "Gortex daemon 探针协议异常: {}",
                    last_proto_err.unwrap_or_else(|| "probe 返回无效响应".to_string())
                ));
            }
        }

        if phase.as_deref() == Some("serving") {
            state.serving_probe_miss_count = state.serving_probe_miss_count.saturating_add(1);
            if state.serving_probe_miss_count >= 10 {
                state.serving_probe_miss_count = 0;
                if cli_alive_fn() {
                    return DaemonReadyTick::Ready;
                }
            }
        } else {
            state.serving_probe_miss_count = 0;
        }

        match proc_alive_fn(&mut state.last_heavy_scan) {
            Some(true) => state.zero_pid_ticks = 0,
            Some(false) => {
                state.zero_pid_ticks = state.zero_pid_ticks.saturating_add(1);
                if started.elapsed() >= min_exit_grace && state.zero_pid_ticks >= 2 {
                    return DaemonReadyTick::ProcessExited;
                }
            }
            None => {}
        }

        DaemonReadyTick::Pending
    }

    fn format_daemon_exited_message(install_root: &Path, monitor_mode: bool) -> String {
        let tail = read_daemon_stderr_tail(install_root, 6);
        if monitor_mode {
            if tail.is_empty() {
                "Gortex daemon 启动过程中意外退出，请检查 run/daemon.log 或 run/daemon.stderr.log。"
                    .to_string()
            } else {
                format!("Gortex daemon 启动失败（进程已退出）: {}", tail)
            }
        } else if tail.is_empty() {
            "Gortex daemon 启动过程中意外退出: 请检查 run/daemon.log 或 run/daemon.stderr.log"
                .to_string()
        } else {
            format!("Gortex daemon 启动过程中意外退出: {}", tail)
        }
    }

    fn check_cli_daemon_alive(exe: &Path) -> bool {
        Self::clear_tracked_status_cache();
        let exe_str = exe.to_string_lossy().to_string();
        let (_, _, alive, _) = Self::query_daemon_tracked_details(&exe_str);
        alive
    }

    fn read_daemon_phase_and_failure(install_root: &Path) -> (Option<String>, Option<String>) {
        let phase = Self::read_daemon_state_at(install_root).and_then(|s| s.startup_phase);
        let failure = Self::daemon_startup_failure_from_state(install_root);
        (phase, failure)
    }

    /// 轻量高频巡检等待 daemon 就绪（无硬时间上限，但支持取消与协议/serving 兜底）：
    /// 优先通过 AF_UNIX probe 确认就绪，当 state 已处于 `serving` 或 probe 协议不兼容时回退 CLI 校验，
    /// 仅在就绪、主动取消、协议异常或进程意外退出时返回。
    fn wait_for_daemon_ready_cancellable<F>(exe: &Path, mut should_cancel: F) -> Result<(), String>
    where
        F: FnMut() -> bool,
    {
        let install_root = Self::get_install_dir();
        let mut poll_state = DaemonReadinessPollState::default();

        loop {
            let tick = Self::advance_daemon_readiness_tick(
                &mut poll_state,
                &mut || Self::query_daemon_probe_status(&install_root),
                &mut || Self::read_daemon_phase_and_failure(&install_root),
                &mut || Self::check_cli_daemon_alive(exe),
                &mut |last_scan| Self::is_any_daemon_process_alive_throttled(&install_root, last_scan),
                &mut should_cancel,
                Duration::from_secs(3),
            );
            match tick {
                DaemonReadyTick::Pending => std::thread::sleep(Duration::from_millis(250)),
                DaemonReadyTick::Ready => {
                    DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                    Self::clear_tracked_status_cache();
                    Self::broadcast_status_update_async();
                    return Ok(());
                }
                DaemonReadyTick::Failed(err) => {
                    DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                    return Err(err);
                }
                DaemonReadyTick::ProcessExited => {
                    DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                    return Err(Self::format_daemon_exited_message(&install_root, false));
                }
                DaemonReadyTick::Cancelled => {
                    DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                    return Err("已取消等待 Gortex daemon 就绪".to_string());
                }
            }
        }
    }

    fn spawn_daemon_ready_monitor() {
        let gen = DAEMON_MONITOR_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        let install_root = Self::get_install_dir();
        let exe = Self::get_executable_path();
        std::thread::spawn(move || {
            let mut last_phase = Self::read_daemon_state().and_then(|s| s.startup_phase);
            let mut poll_state = DaemonReadinessPollState::default();

            loop {
                let tick = Self::advance_daemon_readiness_tick(
                    &mut poll_state,
                    &mut || Self::query_daemon_probe_status(&install_root),
                    &mut || Self::read_daemon_phase_and_failure(&install_root),
                    &mut || exe.is_file() && Self::check_cli_daemon_alive(&exe),
                    &mut |last_scan| {
                        Self::is_any_daemon_process_alive_throttled(&install_root, last_scan)
                    },
                    &mut || DAEMON_MONITOR_GENERATION.load(Ordering::SeqCst) != gen,
                    Duration::from_secs(3),
                );

                match tick {
                    DaemonReadyTick::Cancelled => return,
                    DaemonReadyTick::Ready => {
                        DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                        Self::clear_tracked_status_cache();
                        Self::set_task_notice(None);
                        Self::set_reconcile_followup_needed(true);
                        Self::broadcast_status_update_async();
                        return;
                    }
                    DaemonReadyTick::Failed(notice) => {
                        DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                        Self::clear_tracked_status_cache();
                        Self::set_task_notice(Some(notice));
                        Self::broadcast_status_update_async();
                        return;
                    }
                    DaemonReadyTick::ProcessExited => {
                        DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                        Self::clear_tracked_status_cache();
                        Self::set_task_notice(Some(Self::format_daemon_exited_message(
                            &install_root,
                            true,
                        )));
                        Self::broadcast_status_update_async();
                        return;
                    }
                    DaemonReadyTick::Pending => {
                        let cur_phase = Self::read_daemon_state().and_then(|s| s.startup_phase);
                        if cur_phase != last_phase {
                            last_phase = cur_phase;
                            Self::clear_tracked_status_cache();
                            Self::broadcast_status_update_async();
                        }
                        std::thread::sleep(Duration::from_millis(300));
                    }
                }
            }
        });
    }

    fn finish_spawn_and_start_monitor(
        install_root: &Path,
        ready_msg: &str,
        initializing_msg: &str,
    ) -> Result<String, String> {
        for _ in 0..8 {
            if Self::query_daemon_probe_fast(install_root).is_some() {
                DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                Self::clear_tracked_status_cache();
                Self::broadcast_status_update_async();
                return Ok(ready_msg.to_string());
            }
            if let Some(fail_msg) = Self::daemon_startup_failure_from_state(install_root) {
                DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                return Err(format!("启动 Gortex daemon 失败: {}", fail_msg));
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        if Self::is_any_daemon_process_alive() {
            Self::spawn_daemon_ready_monitor();
            Self::clear_tracked_status_cache();
            Self::broadcast_status_update_async();
            return Ok(initializing_msg.to_string());
        }

        DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
        let tail = read_daemon_stderr_tail(install_root, 6);
        let detail = if tail.is_empty() {
            "请检查 run/daemon.log 或 run/daemon.stderr.log".to_string()
        } else {
            tail
        };
        Err(format!("启动 Gortex daemon 失败（进程已退出）: {}", detail))
    }

    fn prepare_or_spawn_daemon_locked(
        exe: &Path,
        install_root: &Path,
        reset_monitor_and_notice: bool,
    ) -> Result<(bool, bool, Option<u32>, Option<String>), String> {
        let _start_lock = Self::acquire_daemon_start_lock(install_root);

        if Self::query_daemon_probe_fast(install_root).is_some() {
            DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
            return Ok((true, false, None, None));
        }

        let (mut proc_running, mut proc_starting, mut daemon_pid, mut startup_phase) =
            Self::get_daemon_detailed_status();
        if !proc_starting
            && !proc_running
            && !Self::find_live_gortex_daemon_pids(install_root).is_empty()
            && Self::read_daemon_state_at(install_root).is_none()
        {
            // 若刚刚被并发进程拉起且尚未写出 daemon.state.json，短等 bootstrap 落地避免误杀
            Self::wait_for_daemon_bootstrap_signal(install_root, Duration::from_millis(1200));
            if Self::query_daemon_probe_fast(install_root).is_some() {
                DAEMON_STARTUP_GRACE_ACTIVE.store(false, Ordering::SeqCst);
                return Ok((true, false, None, None));
            }
            (proc_running, proc_starting, daemon_pid, startup_phase) =
                Self::get_daemon_detailed_status();
        }

        if proc_starting {
            return Ok((false, true, daemon_pid, startup_phase));
        }

        if proc_running {
            let exe_str = exe.to_string_lossy().to_string();
            let (_, health, alive, _) = Self::query_daemon_tracked_details(&exe_str);
            if alive && (health == "serving" || health == "indexing") {
                return Ok((true, false, daemon_pid, None));
            }
        }

        let live_daemon_pids = Self::find_live_gortex_daemon_pids(install_root);
        if !live_daemon_pids.is_empty() || proc_running {
            warn!(
                "检测到残留的未响应 Gortex 进程 (PIDs: {:?})，自动清理残留并释放存储排他锁...",
                live_daemon_pids
            );
            let _ = Self::stop_all_processes(GORTEX_PROCESS_STOP_TIMEOUT);
            Self::clear_runtime_files(install_root);
            Self::clear_tracked_status_cache();
            invalidate_process_cache();
        }

        if reset_monitor_and_notice {
            Self::cancel_daemon_ready_monitor();
            Self::set_task_notice(None);
        }
        Self::spawn_daemon_process(exe)?;
        // 锁内短等 daemon.state.json / probe 落地，防止并发的 bridge 在状态文件写出前重复拉起
        Self::wait_for_daemon_bootstrap_signal(install_root, Duration::from_millis(1200));
        Ok((false, false, None, None))
    }

    pub fn trigger_start_daemon() -> Result<String, String> {
        let exe = Self::get_executable_path();
        if !exe.is_file() {
            return Err("gortex.exe 不存在，请先安装 Gortex".to_string());
        }
        let install_root = Self::get_install_dir();

        let (already_ready, already_starting, daemon_pid, startup_phase) =
            Self::prepare_or_spawn_daemon_locked(&exe, &install_root, true)?;
        if already_ready {
            return Ok("检测到 Gortex daemon 正在运行中，已自动完成受管接管。".to_string());
        }
        if already_starting {
            let phase_str = startup_phase.as_deref().unwrap_or("starting");
            info!(
                "检测到 Gortex 守护进程正在启动初始化 ({}, PID: {:?})，挂载后台无上限巡检...",
                phase_str, daemon_pid
            );
            Self::spawn_daemon_ready_monitor();
            let msg = match phase_str {
                "migrating" => "Gortex daemon 正在迁移与优化数据库，后台巡检将持续跟踪直到就绪。",
                "opening_store" => "Gortex daemon 正在打开并校验数据存储，后台巡检将持续跟踪直到就绪。",
                _ => "Gortex daemon 正在启动初始化，后台巡检将持续跟踪直到就绪。",
            };
            return Ok(msg.to_string());
        }

        Self::finish_spawn_and_start_monitor(
            &install_root,
            "Gortex daemon 已启动",
            "Gortex daemon 已发起启动，正在后台初始化并通过高频巡检自动确认就绪。",
        )
    }

    pub fn trigger_recover_daemon() -> Result<String, String> {
        let exe = Self::get_executable_path();
        if !exe.is_file() {
            return Err("gortex.exe 不存在，请先安装 Gortex".to_string());
        }
        let install_root = Self::get_install_dir();

        info!("正在执行 Gortex daemon 强力接管与重置自愈...");
        TRACK_CANCEL_GENERATION.fetch_add(1, Ordering::SeqCst);
        DAEMON_STOP_GENERATION.fetch_add(1, Ordering::SeqCst);
        {
            let _start_lock = Self::acquire_daemon_start_lock(&install_root);
            Self::cancel_daemon_ready_monitor();
            let _ = Self::stop_all_processes(GORTEX_PROCESS_STOP_TIMEOUT);
            Self::clear_runtime_files(&install_root);
            Self::clear_tracked_status_cache();
            invalidate_process_cache();
            Self::set_task_notice(None);

            Self::spawn_daemon_process(&exe)?;
            Self::wait_for_daemon_bootstrap_signal(&install_root, Duration::from_millis(1200));
        }

        Self::finish_spawn_and_start_monitor(
            &install_root,
            "Gortex daemon 已重置并成功接管启动",
            "Gortex daemon 已重置并重新拉起，正在后台初始化并通过高频巡检自动确认就绪。",
        )
    }

    pub fn start_daemon() -> Result<(), String> {
        Self::start_daemon_with_cancel(|| false)
    }

    fn start_daemon_with_cancel<F>(extra_cancel: F) -> Result<(), String>
    where
        F: FnMut() -> bool,
    {
        let exe = Self::get_executable_path();
        if !exe.is_file() {
            return Err("gortex.exe 不存在，请先安装 Gortex".to_string());
        }
        let install_root = Self::get_install_dir();
        let cancel_gen = TRACK_CANCEL_GENERATION.load(Ordering::SeqCst);
        let mut extra_cancel = extra_cancel;

        let (already_ready, already_starting, daemon_pid, startup_phase) =
            Self::prepare_or_spawn_daemon_locked(&exe, &install_root, false)?;
        if already_ready {
            if let Some(pid) = daemon_pid {
                info!(
                    "检测到 Gortex daemon 正在运行中 (PID: {})，自动完成受管接管，无需重复启动",
                    pid
                );
            }
            return Ok(());
        }
        if already_starting {
            info!(
                "检测到 Gortex 守护进程正在启动初始化 ({}, PID: {:?})，无需重复启动，进入无上限就绪巡检...",
                startup_phase.unwrap_or_else(|| "starting".to_string()),
                daemon_pid
            );
        }
        Self::wait_for_daemon_ready_cancellable(&exe, || {
            TRACK_CANCEL_GENERATION.load(Ordering::SeqCst) != cancel_gen || extra_cancel()
        })
    }

    pub fn stop_daemon() -> Result<(), String> {
        TRACK_CANCEL_GENERATION.fetch_add(1, Ordering::SeqCst);
        DAEMON_STOP_GENERATION.fetch_add(1, Ordering::SeqCst);
        Self::cancel_daemon_ready_monitor();
        let exe = Self::get_executable_path();
        if exe.is_file() {
            let mut cmd = new_silent_command(&exe);
            cmd.args(["daemon", "stop"]);
            for (k, v) in Self::get_managed_env_vars(&exe) {
                cmd.env(k, v);
            }
            let _ = cmd.output();
        } else {
            let mut cmd = new_silent_command(GORTEX_EXECUTABLE_NAME);
            cmd.args(["daemon", "stop"]);
            let _ = cmd.output();
        }

        let _ = Self::stop_all_processes(GORTEX_PROCESS_STOP_TIMEOUT);
        Self::clear_runtime_files(&Self::get_install_dir());
        Self::clear_tracked_status_cache();
        invalidate_process_cache();
        Ok(())
    }

    pub(super) fn cleanup_project_gortex_artifacts(
        exe_str: &str,
        target_keys: &[String],
        install_root: &Path,
        purge_gortex_dir: bool,
        warnings: &mut Vec<String>,
    ) {
        let mut push_warn = |w: String| {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        };
        for key in target_keys {
            for w in gortex_remove_project_mcp(exe_str, key, install_root) {
                push_warn(w);
            }
            for w in remove_project_gortex_prompt_docs(key, install_root, purge_gortex_dir) {
                push_warn(w);
            }
            if purge_gortex_dir {
                if let Err(e) = remove_managed_gortex_yaml(key) {
                    push_warn(e);
                }
            }
            if let Err(e) = sync_project_git_exclude(key, true) {
                push_warn(format!(".git/info/exclude 清理: {}", e));
            }
        }
    }

    pub(super) fn provision_project_gortex_artifacts(
        project: &str,
        exe_str: &str,
        install_root: &Path,
        overwrite_docs: bool,
        warnings: &mut Vec<String>,
    ) -> bool {
        let watch_changed = match ensure_gortex_watch_config(project) {
            Ok(changed) => changed,
            Err(e) => {
                warnings.push(format!("自动监视配置: {}", e));
                false
            }
        };
        let enabled_docs = enabled_gortex_prompt_doc_set(&Self::read_app_config());
        warnings.extend(ensure_project_gortex_docs_mode_with_filter(
            project,
            install_root,
            overwrite_docs,
            Some(&enabled_docs),
        ));
        warnings.extend(upsert_project_cursor_rule_owned_with_docs(
            project,
            install_root,
            Some(&enabled_docs),
        ));
        warnings.extend(gortex_register_project_mcp_for_project(
            project,
            exe_str,
            install_root,
            None,
        ));
        if let Err(e) = sync_project_git_exclude(project, false) {
            warnings.push(format!(".git/info/exclude: {}", e));
        }
        watch_changed
    }



    fn remove_global_mcp_config_only_with_hooks(
        agent: &str,
        install_root: &Path,
        clean_legacy_hooks: bool,
        warnings: &mut Vec<String>,
    ) {
        match agent {
            "codex" => {
                if let Err(e) = update_codex_mcp_config_owned("", install_root, true) {
                    warnings.push(format!("Codex: {}", e));
                }
            }
            "opencode" => {
                if let Err(e) = update_opencode_mcp_config_owned("", install_root, true) {
                    warnings.push(format!("OpenCode: {}", e));
                }
            }
            _ => {
                if let Err(e) = update_json_mcp_config_owned(agent, "", install_root, true) {
                    warnings.push(format!("{}: {}", agent, e));
                }
                if agent == "antigravity" {
                    let _ = remove_legacy_antigravity_mcp(install_root);
                }
            }
        }
        if clean_legacy_hooks {
            crate::tools::gortex::legacy_hook_cleaner::clean_legacy_gortex_hooks_for_agent(agent, install_root);
        }
    }

    fn remove_global_mcp_config_only(
        agent: &str,
        install_root: &Path,
        warnings: &mut Vec<String>,
    ) {
        Self::remove_global_mcp_config_only_with_hooks(agent, install_root, true, warnings);
    }

    fn unique_all_global_prompt_paths() -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        for agent in GORTEX_AGENTS {
            for p in gortex_prompt_paths(agent) {
                let key = clean_path_str(&p.to_string_lossy()).to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(p);
                }
            }
        }
        out
    }

    fn write_global_mcp_config_only(
        agent: &str,
        install_root: &Path,
        exe_str: &str,
        warnings: &mut Vec<String>,
    ) {
        match agent {
            "codex" => {
                if let Err(e) = update_codex_mcp_config_owned(exe_str, install_root, false) {
                    warnings.push(format!("Codex MCP: {}", e));
                }
            }
            "opencode" => {
                if let Err(e) = update_opencode_mcp_config_owned(exe_str, install_root, false) {
                    warnings.push(format!("OpenCode MCP: {}", e));
                }
            }
            _ => {
                if let Err(e) = update_json_mcp_config_owned(agent, exe_str, install_root, false) {
                    warnings.push(format!("{} MCP: {}", agent, e));
                }
                if agent == "antigravity" {
                    let _ = remove_legacy_antigravity_mcp(install_root);
                }
            }
        }
    }

    fn register_global_mcp_config_only(
        agent: &str,
        install_root: &Path,
        exe_str: &str,
        warnings: &mut Vec<String>,
    ) -> bool {
        Self::remove_global_mcp_config_only(agent, install_root, warnings);
        if !gortex_agent_available(agent) {
            return false;
        }
        Self::write_global_mcp_config_only(agent, install_root, exe_str, warnings);
        true
    }

    fn sync_global_prompt_for_agent(
        agent: &str,
        cfg: &crate::common::AppConfig,
        agent_available: bool,
        warnings: &mut Vec<String>,
    ) {
        let paths = gortex_prompt_paths(agent);
        if paths.is_empty() {
            return;
        }
        let enabled_docs = enabled_gortex_prompt_doc_set(cfg);
        let builtin_body = gortex_builtin_prompt_body_for_docs(Some(&enabled_docs));
        let is_shared_gemini = agent == "antigravity" || agent == "gemini";
        let this_active = cfg.is_platform_mcp_enabled(agent) && agent_available;

        if is_shared_gemini {
            let other = if agent == "antigravity" {
                "gemini"
            } else {
                "antigravity"
            };
            let other_active = cfg.is_platform_mcp_enabled(other) && gortex_agent_available(other);
            for p in paths {
                if this_active {
                    if let Err(e) = remove_gortex_prompt(&p, "") {
                        warnings.push(format!("清理全局提示词 ({}): {}", p.display(), e));
                    }
                    if let Err(e) = upsert_gortex_prompt(&p, &builtin_body) {
                        warnings.push(format!("写入全局提示词 ({}): {}", p.display(), e));
                    }
                } else if !other_active {
                    if let Err(e) = remove_gortex_prompt(&p, "") {
                        warnings.push(format!("移除全局提示词 ({}): {}", p.display(), e));
                    }
                }
            }
            return;
        }

        for p in paths {
            if let Err(e) = remove_gortex_prompt(&p, "") {
                warnings.push(format!("清理全局提示词 ({}): {}", p.display(), e));
            }
            if this_active {
                if let Err(e) = upsert_gortex_prompt(&p, &builtin_body) {
                    warnings.push(format!("写入全局提示词 ({}): {}", p.display(), e));
                }
            }
        }
    }

    fn collect_all_known_project_paths(
        config_path: &Path,
        exe_str: Option<&str>,
    ) -> Vec<String> {
        let mut projects = Self::get_tracked_projects();
        let mut push_if_new = |raw: &str| {
            let c = if Path::new(raw).is_dir() {
                canonicalize_clean(Path::new(raw))
                    .map(|p| clean_path_str(&p.to_string_lossy()))
                    .unwrap_or_else(|_| clean_path_str(raw))
            } else {
                clean_path_str(raw)
            };
            if !c.is_empty() && !path_list_contains(&projects, &c) {
                projects.push(c);
            }
        };

        for p in read_gortex_config_repo_paths(config_path) {
            push_if_new(&p);
        }
        if let Some(exe) = exe_str {
            if Self::get_daemon_status().0 {
                let (daemon_projs, _, alive, _) = Self::query_daemon_tracked_details(exe);
                if alive {
                    for dp in daemon_projs {
                        push_if_new(&dp.path);
                    }
                }
            }
        }
        let cfg = Self::read_app_config();
        for p in cfg.gortex_project_mcp_switches.keys() {
            if Path::new(p).is_dir() {
                push_if_new(p);
            }
        }
        projects
    }

    pub async fn register_mcp(platform: Option<&str>) -> Result<Vec<String>, String> {
        let platform_owned = match platform {
            Some(raw) if !raw.trim().is_empty() => {
                let norm = normalize_gortex_agent(raw)
                    .ok_or_else(|| format!("不支持的平台名称: {}", raw.trim()))?;
                Some(norm.to_string())
            }
            _ => None,
        };
        let _op_guard = gortex_lifecycle_lock().lock().await;
        let (warnings, need_reload) = tokio::task::spawn_blocking(move || -> Result<(Vec<String>, bool), String> {
            let _pause_guard = pause_reconcile();
            let exe = Self::get_executable_path();
            if !exe.is_file() {
                return Err("未检测到受管 Gortex，请先安装到同级目录".to_string());
            }
            let exe_str = exe.to_string_lossy().to_string();
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");

            if let Some(ref single_agent) = platform_owned {
                let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                    cfg.set_platform_mcp_enabled(single_agent, true);
                })?;
                let mut warnings = Vec::new();
                cleanup_legacy_global_prompts(&install_root);
                let avail = Self::register_global_mcp_config_only(
                    single_agent,
                    &install_root,
                    &exe_str,
                    &mut warnings,
                );
                Self::sync_global_prompt_for_agent(single_agent, &updated_cfg, avail, &mut warnings);
                if avail {
                    warm_global_agent_patrol_snapshots(single_agent);
                } else {
                    invalidate_global_agent_patrol_snapshots(single_agent);
                }
                refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
                info!("已完成单平台 {} Gortex MCP 注册（已纳入独立巡检）", single_agent);
                return Ok((warnings, false));
            }

            let all_projects = Self::collect_all_known_project_paths(&config_path, Some(&exe_str));
            let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                cfg.gortex_mcp_enabled = 1;
                for &agent in GORTEX_AGENTS {
                    cfg.set_platform_mcp_enabled(agent, true);
                }
                for proj in &all_projects {
                    if Path::new(proj).is_dir() {
                        cfg.set_project_mcp_enabled(proj, true);
                    }
                }
            })?;
            if install_root.is_dir() || gortex_ownership_path(&install_root).is_file() {
                if let Ok(mut ownership) = read_gortex_ownership(&install_root) {
                    if !ownership.project_mcp_enabled {
                        ownership.project_mcp_enabled = true;
                        let _ = write_gortex_ownership(&install_root, &ownership);
                    }
                }
            }

            let mut warnings = Vec::new();
            cleanup_legacy_global_prompts(&install_root);
            let _ = crate::tools::gortex::legacy_hook_cleaner::clean_all_legacy_gortex_hooks(&install_root);

            // 1. 全 7 个平台：先删后建（未安装/无默认配置的平台仅清理残留，不擅自创建）
            let mut agent_avail = std::collections::BTreeMap::new();
            for &agent in GORTEX_AGENTS {
                let avail = Self::register_global_mcp_config_only(
                    agent,
                    &install_root,
                    &exe_str,
                    &mut warnings,
                );
                agent_avail.insert(agent, avail);
            }

            // 2. 全平台全局内置提示词：先删块，再仅为已存在平台按当前开关重新写入
            let enabled_prompt_docs = enabled_gortex_prompt_doc_set(&updated_cfg);
            let builtin_body = gortex_builtin_prompt_body_for_docs(Some(&enabled_prompt_docs));
            let mut prompt_targets: std::collections::BTreeMap<String, (PathBuf, bool)> =
                std::collections::BTreeMap::new();
            for &agent in GORTEX_AGENTS {
                let avail = agent_avail.get(agent).copied().unwrap_or(false);
                for p in gortex_prompt_paths(agent) {
                    let key = clean_path_str(&p.to_string_lossy()).to_ascii_lowercase();
                    let entry = prompt_targets.entry(key).or_insert((p, false));
                    entry.1 = entry.1 || avail;
                }
            }
            for (_, (p, should_write)) in prompt_targets {
                if let Err(e) = remove_gortex_prompt(&p, "") {
                    warnings.push(format!("清理全局提示词 ({}): {}", p.display(), e));
                }
                if should_write {
                    if let Err(e) = upsert_gortex_prompt(&p, &builtin_body) {
                        warnings.push(format!("写入全局提示词 ({}): {}", p.display(), e));
                    }
                }
            }

            // 3. 全部已 track 项目：先删后建部署项目级 .gortex、.gortex.yaml、项目级 MCP 与规则
            for proj in &all_projects {
                if !Path::new(proj).is_dir() {
                    warnings.push(format!("项目目录不存在，已跳过 {}", proj));
                    continue;
                }
                Self::cleanup_project_gortex_artifacts(
                    &exe_str,
                    std::slice::from_ref(proj),
                    &install_root,
                    true,
                    &mut warnings,
                );
                let _ = Self::provision_project_gortex_artifacts(
                    proj,
                    &exe_str,
                    &install_root,
                    true,
                    &mut warnings,
                );
            }

            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            warm_mcp_patrol_snapshots(&all_projects);

            let need_reload = !all_projects.is_empty() && Self::get_daemon_status().0;
            info!("已完成全局全平台与已 track 项目级 Gortex MCP 及提示词注册（总开关=1）");
            Ok((warnings, need_reload))
        })
        .await
        .map_err(|e| format!("注册任务执行失败: {}", e))??;

        if need_reload {
            reload_gortex_daemon_async();
        }
        Ok(warnings)
    }

    /// 全局“移除 MCP”核心实现（可被“移除 MCP”按钮和“卸载”共用）：
    /// 即使此前未点击过“注册 MCP”，也会全量清理 7 个平台的全局 MCP/提示词以及全部已知项目的项目级 MCP/规则/.gortex 目录。
    fn remove_mcp_global_locked(
        install_root: &Path,
        exe_str: &str,
        clean_legacy_hooks: bool,
        clear_project_switches: bool,
        extra_projects: &[String],
    ) -> Result<(Vec<String>, bool), String> {
        let config_path = install_root.join("config").join("gortex").join("config.yaml");

        // 第一时间关闭总开关、全部平台开关、全部项目开关并清空巡检快照
        let tracked_snapshot = Self::get_tracked_projects();
        let _updated_cfg = Self::update_app_config_and_sync(|cfg| {
            cfg.gortex_mcp_enabled = 0;
            for &agent in GORTEX_AGENTS {
                cfg.set_platform_mcp_enabled(agent, false);
            }
            if clear_project_switches {
                cfg.gortex_project_mcp_switches.clear();
            } else {
                let existing_keys: Vec<String> =
                    cfg.gortex_project_mcp_switches.keys().cloned().collect();
                for k in existing_keys {
                    if path_list_contains(&tracked_snapshot, &k) {
                        cfg.set_project_mcp_enabled(&k, false);
                    } else {
                        cfg.remove_project_mcp_switch(&k);
                    }
                }
                for p in &tracked_snapshot {
                    cfg.set_project_mcp_enabled(p, false);
                }
            }
        })?;
        clear_mcp_patrol_snapshots();

        let mut warnings = Vec::new();
        cleanup_legacy_global_prompts(install_root);
        if clean_legacy_hooks {
            let _ = crate::tools::gortex::legacy_hook_cleaner::clean_all_legacy_gortex_hooks(install_root);
        }

        // 1. 全 7 个平台全局 MCP（Codex 仅删 [mcp_servers.gortex]，保留两项输入大小限制参数）
        for agent in GORTEX_AGENTS {
            Self::remove_global_mcp_config_only_with_hooks(
                agent,
                install_root,
                clean_legacy_hooks,
                &mut warnings,
            );
        }

        // 2. 无条件移除所有全局内置提示词块（包含共享的 GEMINI.md）
        for p in Self::unique_all_global_prompt_paths() {
            if let Err(e) = remove_gortex_prompt(&p, "") {
                warnings.push(format!("移除全局提示词 ({}): {}", p.display(), e));
            }
        }

        // 3. 彻底移除所有已 track 与曾受管项目的 .gortex、.gortex.yaml、项目级 MCP、Cursor 规则与 git exclude
        let ownership_snapshot = read_gortex_ownership(install_root).unwrap_or_default();
        let mut targets = Self::collect_all_known_project_paths(&config_path, Some(exe_str));
        for owned_proj in gortex_all_projects_from_ownership(&ownership_snapshot) {
            if !path_list_contains(&targets, &owned_proj) {
                targets.push(owned_proj);
            }
        }
        for legacy_proj in Self::read_legacy_projects_json_only() {
            if !path_list_contains(&targets, &legacy_proj) {
                targets.push(legacy_proj);
            }
        }
        for extra_proj in extra_projects {
            let clean = clean_path_str(extra_proj);
            if !clean.is_empty() && !path_list_contains(&targets, &clean) {
                targets.push(clean);
            }
        }
        Self::cleanup_project_gortex_artifacts(
            exe_str,
            &targets,
            install_root,
            true,
            &mut warnings,
        );

        // 4. 清空 MCP/提示词归属账本（保留 PATH 归属）
        if let Ok(mut ownership) = read_gortex_ownership(install_root) {
            ownership.platforms.clear();
            ownership.project_mcp.clear();
            ownership.project_prompts.clear();
            ownership.artifacts.clear();
            ownership.project_mcp_enabled = false;
            let _ = write_gortex_ownership(install_root, &ownership);
        }

        refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
        clear_mcp_patrol_snapshots();

        let need_reload = !targets.is_empty() && Self::get_daemon_status().0;
        Ok((warnings, need_reload))
    }

    pub async fn remove_mcp(platform: Option<&str>) -> Result<Vec<String>, String> {
        let platform_owned = match platform {
            Some(raw) if !raw.trim().is_empty() => {
                let norm = normalize_gortex_agent(raw)
                    .ok_or_else(|| format!("不支持的平台名称: {}", raw.trim()))?;
                Some(norm.to_string())
            }
            _ => None,
        };
        let _op_guard = gortex_lifecycle_lock().lock().await;
        let (warnings, need_reload) = tokio::task::spawn_blocking(move || -> Result<(Vec<String>, bool), String> {
            let _pause_guard = pause_reconcile();
            let exe = Self::get_executable_path();
            let exe_str = exe.to_string_lossy().to_string();
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");

            if let Some(ref single_agent) = platform_owned {
                let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                    cfg.set_platform_mcp_enabled(single_agent, false);
                })?;
                let mut warnings = Vec::new();
                Self::remove_global_mcp_config_only(single_agent, &install_root, &mut warnings);
                Self::sync_global_prompt_for_agent(single_agent, &updated_cfg, false, &mut warnings);
                invalidate_global_agent_patrol_snapshots(single_agent);
                if !updated_cfg.has_any_patrol_target() {
                    clear_mcp_patrol_snapshots();
                }
                refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
                info!("已移除单平台 {} 全局 MCP 与提示词（巡检将跳过此平台）", single_agent);
                return Ok((warnings, false));
            }

            let (warnings, need_reload) =
                Self::remove_mcp_global_locked(&install_root, &exe_str, true, false, &[])?;
            info!("已全面移除全平台及项目级 Gortex MCP 与提示词（总开关=0，已保留 Codex 大小参数与 track 列表）");
            Ok((warnings, need_reload))
        })
        .await
        .map_err(|e| format!("移除任务执行失败: {}", e))??;

        if need_reload {
            reload_gortex_daemon_async();
        }
        Ok(warnings)
    }

    fn collect_matching_project_keys(
        clean_path: &str,
        config_path: &Path,
        install_root: &Path,
    ) -> Vec<String> {
        let mut keys = vec![clean_path.to_string()];
        let mut push_if_same = |candidate: &str| {
            let c = clean_path_str(candidate);
            if !c.is_empty()
                && paths_refer_same(&c, clean_path)
                && !keys.iter().any(|existing| existing == &c)
            {
                keys.push(c);
            }
        };
        for p in Self::get_tracked_projects() {
            push_if_same(&p);
        }
        for p in read_gortex_config_repo_paths(config_path) {
            push_if_same(&p);
        }
        if let Ok(ownership) = read_gortex_ownership(install_root) {
            for p in gortex_all_projects_from_ownership(&ownership) {
                push_if_same(&p);
            }
        }
        for p in Self::read_app_config().gortex_project_mcp_switches.keys() {
            push_if_same(p);
        }
        keys
    }

    async fn inspect_target_indexing_state(clean_input: &str) -> Result<(String, bool, bool), String> {
        let check_target = Path::new(clean_input);
        let check_path = if check_target.is_dir() {
            canonicalize_clean(check_target)
                .map(|c| clean_path_str(&c.to_string_lossy()))
                .unwrap_or_else(|_| clean_input.to_string())
        } else {
            clean_input.to_string()
        };
        tokio::task::spawn_blocking(move || {
            let (tracked_details, pending_tasks) = Self::snapshot_live_tracking_context(true);
            let is_indexing = Self::is_target_indexing_in(&check_path, &tracked_details, &pending_tasks);
            let pre_admission_only =
                Self::is_pre_admission_pending_only(&check_path, &tracked_details, &pending_tasks);
            (check_path, is_indexing, pre_admission_only)
        })
        .await
        .map_err(|e| format!("检查项目建图状态失败: {}", e))
    }

    async fn check_target_project_indexing(clean_input: &str) -> Result<bool, String> {
        let (_, is_indexing, _) = Self::inspect_target_indexing_state(clean_input).await?;
        Ok(is_indexing)
    }

    pub async fn register_project_mcp(path_str: &str) -> Result<GortexOperationResponse, String> {
        let clean_input = clean_path_str(path_str);
        if clean_input.is_empty() {
            return Err("无效的项目路径".to_string());
        }
        if Self::check_target_project_indexing(&clean_input).await? {
            return Err(format!(
                "该项目正在建图中，请等待建图完成后再注册项目级 MCP: {}",
                clean_input
            ));
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        let (resp, need_reload) = tokio::task::spawn_blocking(move || -> Result<(GortexOperationResponse, bool), String> {
            let _pause_guard = pause_reconcile();
            let exe = Self::get_executable_path();
            if !exe.is_file() {
                return Err("未检测到受管 Gortex，请先安装到同级目录".to_string());
            }
            let p = Path::new(&clean_input);
            if !p.is_dir() {
                return Err(format!("目标项目目录不存在: {}", clean_input));
            }
            let canonical = canonicalize_clean(p).map_err(|e| format!("解析项目路径失败: {}", e))?;
            let clean_path = clean_path_str(&canonical.to_string_lossy());
            let exe_str = exe.to_string_lossy().to_string();
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");

            Self::update_app_config_and_sync(|cfg| {
                cfg.set_project_mcp_enabled(&clean_path, true);
            })?;

            let target_keys =
                Self::collect_matching_project_keys(&clean_path, &config_path, &install_root);
            let mut warnings = Vec::new();
            Self::cleanup_project_gortex_artifacts(
                &exe_str,
                &target_keys,
                &install_root,
                true,
                &mut warnings,
            );
            let watch_changed = Self::provision_project_gortex_artifacts(
                &clean_path,
                &exe_str,
                &install_root,
                true,
                &mut warnings,
            );

            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            warm_project_patrol_snapshots(&clean_path);

            let need_reload = watch_changed && Self::get_daemon_status().0;
            info!("已完成项目级 Gortex MCP 注册与巡检纳入: {}", clean_path);
            Ok((
                GortexOperationResponse {
                    message: format!("已注册项目级 MCP、.gortex 与配置并纳入巡检: {}", clean_path),
                    warnings: if warnings.is_empty() { None } else { Some(warnings) },
                },
                need_reload,
            ))
        })
        .await
        .map_err(|e| format!("注册项目级 MCP 任务执行失败: {}", e))??;

        if need_reload {
            reload_gortex_daemon_async();
        }
        Ok(resp)
    }

    pub async fn remove_project_mcp(path_str: &str) -> Result<GortexOperationResponse, String> {
        let clean_input = clean_path_str(path_str);
        if clean_input.is_empty() {
            return Err("无效的项目路径".to_string());
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        let (resp, need_reload) = tokio::task::spawn_blocking(move || -> Result<(GortexOperationResponse, bool), String> {
            let _pause_guard = pause_reconcile();
            let p = Path::new(&clean_input);
            let clean_path = if p.is_dir() {
                canonicalize_clean(p)
                    .map(|c| clean_path_str(&c.to_string_lossy()))
                    .unwrap_or_else(|_| clean_input.clone())
            } else {
                clean_input.clone()
            };
            let exe = Self::get_executable_path();
            let exe_str = exe.to_string_lossy().to_string();
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");

            let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                cfg.set_project_mcp_enabled(&clean_path, false);
            })?;

            let target_keys =
                Self::collect_matching_project_keys(&clean_path, &config_path, &install_root);
            let mut warnings = Vec::new();
            Self::cleanup_project_gortex_artifacts(
                &exe_str,
                &target_keys,
                &install_root,
                true,
                &mut warnings,
            );

            for key in &target_keys {
                invalidate_project_patrol_snapshots(key);
            }
            if !updated_cfg.has_any_patrol_target() {
                clear_mcp_patrol_snapshots();
            }
            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());

            let need_reload = Self::get_daemon_status().0;
            info!("已移除项目级 Gortex MCP 与配置（巡检将跳过此项目）: {}", clean_path);
            Ok((
                GortexOperationResponse {
                    message: format!("已移除该项目级 MCP、.gortex 与配置文件（巡检已跳过）: {}", clean_path),
                    warnings: if warnings.is_empty() { None } else { Some(warnings) },
                },
                need_reload,
            ))
        })
        .await
        .map_err(|e| format!("移除项目级 MCP 任务执行失败: {}", e))??;

        if need_reload {
            reload_gortex_daemon_async();
        }
        Ok(resp)
    }

    pub async fn set_prompt_doc_switches(
        switches: std::collections::BTreeMap<String, bool>,
    ) -> Result<GortexOperationResponse, String> {
        if switches.is_empty() {
            return Err("未提供需要更新的提示词文档开关".to_string());
        }
        let mut normalized: Vec<(String, bool)> = Vec::with_capacity(switches.len());
        for (raw_name, enabled) in switches {
            let canonical = normalize_gortex_prompt_doc_name(&raw_name)
                .ok_or_else(|| format!("不支持的项目提示词文档: {}", raw_name.trim()))?;
            normalized.push((canonical.to_string(), enabled));
        }

        let _op_guard = gortex_lifecycle_lock().lock().await;
        let resp = tokio::task::spawn_blocking(move || -> Result<GortexOperationResponse, String> {
            let _pause_guard = pause_reconcile();
            let exe = Self::get_executable_path();
            let exe_opt = if exe.is_file() {
                Some(exe.to_string_lossy().to_string())
            } else {
                None
            };
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");

            let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                for (name, enabled) in &normalized {
                    cfg.set_prompt_doc_enabled(name, *enabled);
                }
            })?;

            let enabled_set = enabled_gortex_prompt_doc_set(&updated_cfg);
            // [Filename-sync review warning] Remove both Chinese and English filenames for every disabled key.
            let disabled_names: Vec<String> = PROMPT_DOC_KEYS
                .iter()
                .filter(|&&key| !doc_enabled_by_key(&enabled_set, key))
                .flat_map(|&key| all_filenames_for_key(key))
                .map(str::to_string)
                .collect();

            let ownership_snapshot = read_gortex_ownership(&install_root).unwrap_or_default();
            let mut all_projects =
                Self::collect_all_known_project_paths(&config_path, exe_opt.as_deref());
            for owned_proj in gortex_all_projects_from_ownership(&ownership_snapshot) {
                if !path_list_contains(&all_projects, &owned_proj) {
                    all_projects.push(owned_proj);
                }
            }

            let mut warnings = Vec::new();
            for proj in &all_projects {
                if !disabled_names.is_empty() {
                    for w in remove_project_prompt_docs_by_names(proj, &install_root, &disabled_names) {
                        if !warnings.contains(&w) {
                            warnings.push(w);
                        }
                    }
                }
                if updated_cfg.is_project_mcp_enabled(proj) && Path::new(proj).is_dir() {
                    // 开关变更后对已勾选文档做全量覆盖写入（不做 1:1 核对），确保必读文档索引与开关同步
                    for w in ensure_project_gortex_docs_mode_with_filter(
                        proj,
                        &install_root,
                        true,
                        Some(&enabled_set),
                    ) {
                        if !warnings.contains(&w) {
                            warnings.push(w);
                        }
                    }
                    if gortex_agent_available("cursor") || gortex_cursor_rule_path(proj).is_file() {
                        for w in upsert_project_cursor_rule_owned_with_docs(
                            proj,
                            &install_root,
                            Some(&enabled_set),
                        ) {
                            if !warnings.contains(&w) {
                                warnings.push(w);
                            }
                        }
                    }
                }
            }

            // 同步刷新所有已启用平台的全局前置提示词，确保不引用未勾选的 .gortex/*.md 文档
            let mut global_prompt_warnings = Vec::new();
            for &agent in GORTEX_AGENTS {
                if updated_cfg.is_platform_mcp_enabled(agent) {
                    Self::sync_global_prompt_for_agent(
                        agent,
                        &updated_cfg,
                        gortex_agent_available(agent),
                        &mut global_prompt_warnings,
                    );
                }
            }
            for w in global_prompt_warnings {
                if !warnings.contains(&w) {
                    warnings.push(w);
                }
            }

            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            if updated_cfg.has_any_patrol_target() {
                warm_mcp_patrol_snapshots(&all_projects);
            }

            Ok(GortexOperationResponse {
                message: format!(
                    "已保存项目提示词开关（启用 {}/{} 个文档）。",
                    PROMPT_DOC_KEYS
                        .iter()
                        .filter(|&&key| doc_enabled_by_key(&enabled_set, key))
                        .count(),
                    PROMPT_DOC_KEYS.len()
                ),
                warnings: if warnings.is_empty() { None } else { Some(warnings) },
            })
        })
        .await
        .map_err(|e| format!("更新项目提示词开关失败: {}", e))??;

        Ok(resp)
    }


    /// [Filename-sync review warning] Deletes all localized project `.md` filenames and replaces
    /// managed rule blocks for all seven platforms before recreating the target language version.
    pub async fn set_prompt_language(
        raw_language: String,
    ) -> Result<GortexOperationResponse, String> {
        let target = PromptLanguage::parse_strict(&raw_language)
            .ok_or_else(|| format!("不支持的提示词语言: {}", raw_language.trim()))?;
        let target_code = target.code().to_string();
        let _op_guard = gortex_lifecycle_lock().lock().await;
        let resp = tokio::task::spawn_blocking(move || -> Result<GortexOperationResponse, String> {
            let _pause_guard = pause_reconcile();
            let exe = Self::get_executable_path();
            let exe_opt = if exe.is_file() {
                Some(exe.to_string_lossy().to_string())
            } else {
                None
            };
            let install_root = Self::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");
            let current = Self::read_app_config();
            if PromptLanguage::parse(&current.gortex_prompt_language) == target {
                return Ok(GortexOperationResponse {
                    message: format!("提示词语言已经是 {}。", target.label()),
                    warnings: None,
                });
            }

            let updated_cfg = Self::update_app_config_and_sync(|cfg| {
                cfg.gortex_prompt_language = target_code.clone();
            })?;
            let enabled_set = enabled_gortex_prompt_doc_set(&updated_cfg);
            let all_names = all_prompt_doc_filenames()
                .map(str::to_string)
                .collect::<Vec<_>>();

            let ownership_snapshot = read_gortex_ownership(&install_root).unwrap_or_default();
            let mut all_projects =
                Self::collect_all_known_project_paths(&config_path, exe_opt.as_deref());
            for owned_proj in gortex_all_projects_from_ownership(&ownership_snapshot) {
                if !path_list_contains(&all_projects, &owned_proj) {
                    all_projects.push(owned_proj);
                }
            }

            let mut warnings = Vec::new();
            // Remove every localized project document before recreating the target language.
            for project in &all_projects {
                for warning in remove_project_prompt_docs_by_names(
                    project,
                    &install_root,
                    &all_names,
                ) {
                    if !warnings.contains(&warning) {
                        warnings.push(warning);
                    }
                }
            }

            for project in &all_projects {
                if updated_cfg.is_project_mcp_enabled(project) && Path::new(project).is_dir() {
                    for warning in ensure_project_gortex_docs_mode_with_filter(
                        project,
                        &install_root,
                        true,
                        Some(&enabled_set),
                    ) {
                        if !warnings.contains(&warning) {
                            warnings.push(warning);
                        }
                    }
                    if gortex_agent_available("cursor") || gortex_cursor_rule_path(project).is_file() {
                        for warning in upsert_project_cursor_rule_owned_with_docs(
                            project,
                            &install_root,
                            Some(&enabled_set),
                        ) {
                            if !warnings.contains(&warning) {
                                warnings.push(warning);
                            }
                        }
                    }
                }
            }

            // sync_global_prompt_for_agent removes the managed block before writing
            // the target language, preserving user text around the block.
            let mut global_warnings = Vec::new();
            for &agent in GORTEX_AGENTS {
                if updated_cfg.is_platform_mcp_enabled(agent) {
                    Self::sync_global_prompt_for_agent(
                        agent,
                        &updated_cfg,
                        gortex_agent_available(agent),
                        &mut global_warnings,
                    );
                } else {
                    Self::sync_global_prompt_for_agent(
                        agent,
                        &updated_cfg,
                        false,
                        &mut global_warnings,
                    );
                }
            }
            for warning in global_warnings {
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }

            for &agent in GORTEX_AGENTS {
                invalidate_global_agent_patrol_snapshots(agent);
            }
            for project in &all_projects {
                invalidate_project_patrol_snapshots(project);
            }
            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            if updated_cfg.has_any_patrol_target() {
                warm_mcp_patrol_snapshots(&all_projects);
            }

            Ok(GortexOperationResponse {
                message: format!("已切换全部 Gortex 提示词为 {}。", target.label()),
                warnings: if warnings.is_empty() { None } else { Some(warnings) },
            })
        })
        .await
        .map_err(|e| format!("切换 Gortex 提示词语言失败: {}", e))??;

        Ok(resp)
    }

    pub fn run_diagnostics() -> GortexDiagnosticsResponse {
        let exe = Self::get_executable_path();
        if !exe.is_file() {
            return GortexDiagnosticsResponse {
                doctor_ok: false,
                doctor_output: String::new(),
                doctor_error: "未找到 gortex.exe，请先安装 Gortex".to_string(),
                status_ok: false,
                status_output: String::new(),
                status_error: "未找到 gortex.exe，请先安装 Gortex".to_string(),
                message: "未找到 gortex.exe，请先安装".to_string(),
            };
        }

        let env_vars = Self::get_managed_env_vars(&exe);

        let doctor_res = run_command_capture_timeout(
            &exe,
            &["doctor", "--json"],
            &env_vars,
            GORTEX_DIAGNOSTICS_TIMEOUT,
        );
        let (doctor_ok, doctor_output, doctor_error) = match doctor_res {
            Ok(out) => (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).to_string(),
                String::from_utf8_lossy(&out.stderr).to_string(),
            ),
            Err(e) => (false, String::new(), e),
        };

        let status_res = run_command_capture_timeout(
            &exe,
            &["status"],
            &env_vars,
            GORTEX_DIAGNOSTICS_TIMEOUT,
        );
        let (status_ok, status_output, status_error) = match status_res {
            Ok(out) => (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).to_string(),
                String::from_utf8_lossy(&out.stderr).to_string(),
            ),
            Err(e) => (false, String::new(), e),
        };

        GortexDiagnosticsResponse {
            doctor_ok,
            doctor_output,
            doctor_error,
            status_ok,
            status_output,
            status_error,
            message: "已执行 gortex doctor --json 与 gortex status。".to_string(),
        }
    }

    pub(super) fn format_degraded_reason_detail(
        failed_files: usize,
        index_health_error: &str,
    ) -> String {
        let mut parts = Vec::new();
        if failed_files > 0 {
            parts.push(format!("{} 个文件解析失败", failed_files));
        }
        let err = index_health_error.trim();
        if !err.is_empty() {
            parts.push(err.to_string());
        }
        parts.join("；")
    }

    pub(super) fn check_already_tracked_in(
        target_path: &str,
        tracked_details: &[GortexProjectInfo],
    ) -> Option<String> {
        let proj = tracked_details.iter().find(|p| {
            paths_refer_same(&p.path, target_path)
                && !p.is_external
                && p.in_daemon
                && !p.rebuilding
                && matches!(p.status.as_str(), "ready" | "empty" | "degraded")
        })?;
        Some(match proj.status.as_str() {
            "degraded" => {
                let reason = Self::format_degraded_reason_detail(
                    proj.failed_files,
                    &proj.index_health_error,
                );
                let detail = if reason.is_empty() {
                    String::new()
                } else {
                    format!("（{}）", reason)
                };
                format!(
                    "该项目已在 Gortex 中跟踪并处于已降级状态{}，重复 track 不会重索引；请先点击“验证 doctor/status”排查或排除失败文件，如需重建请先 untrack 后再 track: {}",
                    detail, proj.path
                )
            }
            "empty" => format!(
                "该项目已在 Gortex 中跟踪（当前为空图谱），无需重复 track；如需重建请先 untrack 后再 track: {}",
                proj.path
            ),
            _ => format!(
                "该项目已在 Gortex 中跟踪并处于已就绪状态，无需重复 track: {}",
                proj.path
            ),
        })
    }

    pub async fn track_project(path_str: &str) -> Result<GortexOperationResponse, String> {
        let clean_input = clean_path_str(path_str);
        let p = Path::new(&clean_input);
        if !p.is_dir() {
            return Err(format!("目标项目路径不是有效目录: {}", clean_input));
        }

        let canonical = canonicalize_clean(p).map_err(|e| format!("解析路径失败: {}", e))?;
        let clean_path = clean_path_str(&canonical.to_string_lossy());
        let _exe = Self::get_managed_executable_path()
            .ok_or_else(|| "未检测到受管 Gortex，请先安装到同级目录".to_string())?;

        let _admission_guard = track_admission_lock().lock().await;

        if Self::is_path_pending_action(&clean_path, "untracking") {
            return Err(format!(
                "该项目正在执行 untrack 清理中，请等待完成后再 track: {}",
                clean_path
            ));
        }

        let (tracked_details, pending_tasks) =
            tokio::task::spawn_blocking(|| Self::snapshot_live_tracking_context(true))
                .await
                .map_err(|e| format!("检查 Gortex 建图状态失败: {}", e))?;
        if let Some(active_path) =
            Self::find_blocking_indexing_project_in(&tracked_details, &pending_tasks)
        {
            if paths_refer_same(&active_path, &clean_path) {
                return Err(format!("该项目正在建图中，请等待建图完成: {}", active_path));
            }
            return Err(format!(
                "已有项目正在建图中（{}），请等待建图完成后再 track 下一个项目。",
                active_path
            ));
        }
        if let Some(msg) = Self::check_already_tracked_in(&clean_path, &tracked_details) {
            return Err(msg);
        }

        Self::clear_untrack_suppress(&clean_path);
        Self::set_task_notice(None);
        Self::upsert_pending_task(
            &clean_path,
            "tracking",
            Some("正在触发 Gortex track，等待数据库与 daemon 建图确认...".to_string()),
        );
        Self::set_reconcile_followup_needed(true);
        Self::set_track_trigger_stage(&clean_path, TrackTriggerStage::PreparingDaemon);
        Self::clear_tracked_status_cache();

        let task_path = clean_path.clone();
        tokio::spawn(async move {
            Self::execute_track_trigger_background(&task_path).await;
        });
        Self::broadcast_status_update_async();

        Ok(GortexOperationResponse {
            message: "已触发 Gortex track，正在后台建图并将通过定时巡检自动确认完成。".to_string(),
            warnings: None,
        })
    }

    async fn execute_track_trigger_background(clean_path: &str) {
        struct TrackTriggerGuard;
        impl Drop for TrackTriggerGuard {
            fn drop(&mut self) {
                GortexService::clear_track_trigger_state();
            }
        }
        Self::set_track_trigger_stage(clean_path, TrackTriggerStage::PreparingDaemon);
        let _trigger_guard = TrackTriggerGuard;

        if !Self::is_path_pending_action(clean_path, "tracking") {
            return;
        }
        let trigger_res = Self::track_project_inner(clean_path).await;

        match trigger_res {
            Ok(()) => {
                // 立即尝试一次状态核验；若小项目已建图完毕可当场收口，否则交由 2s 轮询自动确认
                Self::set_reconcile_followup_needed(true);
                let _ = super::reconcile::reconcile_tracks_once().await;
                Self::clear_tracked_status_cache();
                Self::broadcast_status_update_async();
            }
            Err(err) => {
                if Self::is_path_pending_action(clean_path, "tracking") {
                    warn!("[Gortex Track] 后台触发失败 ({}): {}", clean_path, err);
                    Self::remove_pending_task(clean_path, Some("tracking"));
                    Self::set_task_notice(Some(err));
                    Self::clear_tracked_status_cache();
                    Self::broadcast_status_update_async();
                }
            }
        }
    }

    pub(super) fn format_track_completed_notice(
        completed_tracking: &[String],
        failed_tracking: &[(String, String)],
        expired_tracking: &[String],
        stalled_unloaded: &[String],
    ) -> Option<String> {
        if completed_tracking.is_empty()
            || !failed_tracking.is_empty()
            || !expired_tracking.is_empty()
            || !stalled_unloaded.is_empty()
        {
            return None;
        }
        if completed_tracking.len() == 1 {
            Some(format!("Gortex 建图已完成并入库就绪: {}", completed_tracking[0]))
        } else {
            Some(format!(
                "已完成 {} 个项目的 Gortex 建图并入库就绪。",
                completed_tracking.len()
            ))
        }
    }

    pub(super) fn probe_has_active_repo(
        probe: Option<&super::bridge::DaemonProbeResult>,
        keys: &[String],
    ) -> bool {
        probe
            .map(|p| {
                p.tracked_repos.iter().any(|r| {
                    path_matches_any_key(&r.path, keys)
                        && matches!(
                            normalize_probe_repo_status(&r.state),
                            "indexing" | "identity_pending" | "ready" | "empty"
                        )
                })
            })
            .unwrap_or(false)
    }

    fn is_track_accepted_in_daemon_or_store(
        install_root: &Path,
        exe: &Path,
        exe_str: &str,
        track_keys: &[String],
    ) -> bool {
        Self::clear_tracked_status_cache();
        let in_daemon = if let Some(probe) = Self::query_daemon_probe_fast(install_root) {
            probe.tracked_repos.iter().any(|r| {
                path_matches_any_key(&r.path, track_keys)
                    && !matches!(
                        normalize_probe_repo_status(&r.state),
                        "failed" | "collision" | "missing"
                    )
            })
        } else {
            let (daemon_projs, _, alive, _) = Self::query_daemon_tracked_details(exe_str);
            alive
                && daemon_projs.iter().any(|p| {
                    path_matches_any_key(&p.path, track_keys)
                        && !matches!(p.status.as_str(), "failed" | "collision" | "missing")
                })
        };
        if in_daemon {
            return true;
        }
        Self::query_gortex_store_repos(exe, None)
            .map(|rows| rows.iter().any(|r| path_matches_any_key(&r.path, track_keys)))
            .unwrap_or(false)
    }

    async fn rollback_prewritten_track_config(
        config_path: &Path,
        clean_path: &str,
        config_inserted: bool,
    ) {
        if !config_inserted {
            return;
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        if let Err(err) = remove_project_from_gortex_config(config_path, clean_path) {
            warn!(
                "[Gortex Track] 回滚预写 config.yaml 失败 ({}): {}",
                clean_path, err
            );
        }
    }

    async fn rollback_if_track_not_accepted(
        install_root: &Path,
        exe: &Path,
        exe_str: &str,
        track_keys: &[String],
        config_path: &Path,
        clean_path: &str,
        config_inserted: bool,
    ) -> bool {
        if Self::is_track_accepted_in_daemon_or_store(install_root, exe, exe_str, track_keys) {
            return true;
        }
        Self::rollback_prewritten_track_config(config_path, clean_path, config_inserted).await;
        false
    }

    async fn run_track_cli_cancellable(
        exe: &Path,
        args: &[&str],
        clean_path: &str,
        cancel_gen: u64,
    ) -> Result<(bool, String, String), String> {
        let cancel_path = clean_path.to_string();
        let _cli_guard = ActiveTrackCliGuard::enter();
        Self::run_gortex_cli_cancellable_capture(exe, args, move || {
            !Self::is_path_pending_action(&cancel_path, "tracking")
                || Self::is_untrack_suppressed(&cancel_path)
                || TRACK_CANCEL_GENERATION.load(Ordering::SeqCst) != cancel_gen
        })
        .await
    }

    async fn track_project_inner(clean_path: &str) -> Result<(), String> {
        let exe = Self::get_managed_executable_path()
            .ok_or_else(|| "未检测到受管 Gortex，请先安装到同级目录".to_string())?;
        let install_root = Self::get_install_dir();
        let config_path = install_root.join("config").join("gortex").join("config.yaml");
        let exe_str = exe.to_string_lossy().to_string();
        let cancel_gen = TRACK_CANCEL_GENERATION.load(Ordering::SeqCst);
        let track_keys = vec![clean_path.to_string()];

        let is_cancelled = || {
            !Self::is_path_pending_action(clean_path, "tracking")
                || Self::is_untrack_suppressed(clean_path)
                || TRACK_CANCEL_GENERATION.load(Ordering::SeqCst) != cancel_gen
        };
        if is_cancelled() {
            return Err("已取消 Gortex track 任务".to_string());
        }

        let probe_before = Self::query_daemon_probe_fast(&install_root);
        let daemon_initially_ready = Self::get_daemon_status().0 && probe_before.is_some();

        // 在启动 daemon / 触发建图前写入带 workspace/project 的 config.yaml 并同步巡检快照，
        // 让首轮建图直接拿到最终 slug，避免建完第一遍后被 reload 诱发整仓驱逐重索引。
        let config_inserted = {
            let _op_guard = gortex_lifecycle_lock().lock().await;
            if is_cancelled() {
                return Err("已取消 Gortex track 任务".to_string());
            }
            let inserted = matches!(
                upsert_project_in_gortex_config(&config_path, "default", clean_path),
                Ok(true)
            );
            if inserted {
                refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            }
            inserted
        };

        if !daemon_initially_ready {
            let cancel_path = clean_path.to_string();
            let start_res = tokio::task::spawn_blocking(move || {
                Self::start_daemon_with_cancel(move || {
                    !Self::is_path_pending_action(&cancel_path, "tracking")
                        || Self::is_untrack_suppressed(&cancel_path)
                        || TRACK_CANCEL_GENERATION.load(Ordering::SeqCst) != cancel_gen
                })
            })
            .await
            .map_err(|e| format!("启动 Gortex daemon 失败: {}", e))?;
            if let Err(err) = start_res {
                Self::rollback_prewritten_track_config(&config_path, clean_path, config_inserted)
                    .await;
                return Err(err);
            }
        }

        if is_cancelled() {
            Self::rollback_if_track_not_accepted(
                &install_root,
                &exe,
                &exe_str,
                &track_keys,
                &config_path,
                clean_path,
                config_inserted,
            )
            .await;
            return Err("已取消 Gortex track 任务".to_string());
        }

        let probe_now = if daemon_initially_ready {
            probe_before
        } else {
            Self::query_daemon_probe_fast(&install_root)
        };
        let already_loaded_before = Self::probe_has_active_repo(probe_now.as_ref(), &track_keys);
        let plan = choose_track_execution_plan(
            daemon_initially_ready,
            config_inserted,
            already_loaded_before,
        );

        let mut used_daemon_reload = false;
        let run_track_cli = match plan {
            TrackExecutionPlan::AlreadyAdmittedByStart => false,
            TrackExecutionPlan::DaemonReloadThenFallbackTrack => {
                info!(
                    "Triggering gortex daemon reload to admit {} with configured workspace/project slugs",
                    clean_path
                );
                Self::set_track_trigger_stage(clean_path, TrackTriggerStage::InvokingCli);
                let _ = Self::run_track_cli_cancellable(
                    &exe,
                    &["daemon", "reload"],
                    clean_path,
                    cancel_gen,
                )
                .await;
                if Self::is_track_accepted_in_daemon_or_store(
                    &install_root,
                    &exe,
                    &exe_str,
                    &track_keys,
                ) {
                    used_daemon_reload = true;
                    false
                } else if is_cancelled() {
                    Self::rollback_prewritten_track_config(
                        &config_path,
                        clean_path,
                        config_inserted,
                    )
                    .await;
                    return Err("已取消 Gortex track 任务".to_string());
                } else {
                    true
                }
            }
            TrackExecutionPlan::CliTrack => true,
        };

        if run_track_cli {
            info!("Triggering gortex track on {}", clean_path);
            Self::set_track_trigger_stage(clean_path, TrackTriggerStage::InvokingCli);
            let track_res = Self::run_track_cli_cancellable(
                &exe,
                &["track", clean_path],
                clean_path,
                cancel_gen,
            )
            .await;
            Self::set_track_trigger_stage(clean_path, TrackTriggerStage::Finalizing);

            match track_res {
                Ok((true, _, _)) => {}
                Ok((false, stdout, stderr)) => {
                    if !Self::rollback_if_track_not_accepted(
                        &install_root,
                        &exe,
                        &exe_str,
                        &track_keys,
                        &config_path,
                        clean_path,
                        config_inserted,
                    )
                    .await
                    {
                        let detail = if !stderr.is_empty() { stderr } else { stdout };
                        return Err(format!("Gortex track 失败: {}", detail));
                    }
                }
                Err(e) => {
                    if !Self::rollback_if_track_not_accepted(
                        &install_root,
                        &exe,
                        &exe_str,
                        &track_keys,
                        &config_path,
                        clean_path,
                        config_inserted,
                    )
                    .await
                    {
                        return Err(format!("Gortex track 失败: {}", e));
                    }
                    warn!(
                        "gortex track command interrupted after being accepted by daemon/store: {}",
                        e
                    );
                }
            }
        } else {
            Self::set_track_trigger_stage(clean_path, TrackTriggerStage::Finalizing);
        }

        let config_updated_after = {
            let _op_guard = gortex_lifecycle_lock().lock().await;
            if !Self::is_path_pending_action(clean_path, "tracking")
                || Self::is_untrack_suppressed(clean_path)
            {
                return Ok(());
            }
            let updated = matches!(
                upsert_project_in_gortex_config(&config_path, "default", clean_path),
                Ok(true)
            );
            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            updated
        };

        let already_loaded_or_loading = Self::probe_has_active_repo(
            Self::query_daemon_probe_fast(&install_root).as_ref(),
            &track_keys,
        );
        if should_reload_after_track(
            used_daemon_reload,
            run_track_cli,
            config_inserted,
            config_updated_after,
            already_loaded_or_loading,
        ) {
            reload_gortex_daemon_async();
        }
        Ok(())
    }

    fn collect_untrack_targets(
        clean_path: &str,
        daemon_projs: &[GortexProjectInfo],
        config_paths: &[String],
        local_tracked: &[String],
    ) -> (String, Vec<String>) {
        let mut keys: Vec<String> = Vec::new();
        let push_unique = |list: &mut Vec<String>, candidate: &str| {
            let c = clean_path_str(candidate);
            if !c.is_empty() && !list.iter().any(|existing| existing.eq_ignore_ascii_case(&c)) {
                list.push(c);
            }
        };

        push_unique(&mut keys, clean_path);
        let p = Path::new(clean_path);
        if p.exists() {
            if let Ok(canon) = canonicalize_clean(p) {
                push_unique(&mut keys, &canon.to_string_lossy());
            }
        }

        let mut expanded = true;
        while expanded {
            expanded = false;
            let snapshot = keys.clone();
            for candidate in daemon_projs
                .iter()
                .map(|d| d.path.as_str())
                .chain(config_paths.iter().map(|s| s.as_str()))
                .chain(local_tracked.iter().map(|s| s.as_str()))
            {
                if path_matches_any_key(candidate, &snapshot) {
                    let before = keys.len();
                    push_unique(&mut keys, candidate);
                    let cp = clean_path_str(candidate);
                    let p_cand = Path::new(&cp);
                    if p_cand.exists() {
                        if let Ok(canon) = canonicalize_clean(p_cand) {
                            push_unique(&mut keys, &canon.to_string_lossy());
                        }
                    }
                    if keys.len() != before {
                        expanded = true;
                    }
                }
            }
        }

        let primary = daemon_projs
            .iter()
            .find(|d| path_matches_any_key(&d.path, &keys))
            .map(|d| clean_path_str(&d.path))
            .or_else(|| {
                config_paths
                    .iter()
                    .find(|c| path_matches_any_key(c, &keys))
                    .map(|c| clean_path_str(c))
            })
            .or_else(|| {
                local_tracked
                    .iter()
                    .find(|l| path_matches_any_key(l, &keys))
                    .map(|l| clean_path_str(l))
            })
            .unwrap_or_else(|| keys.last().cloned().unwrap_or_else(|| clean_path.to_string()));

        (primary, keys)
    }

    fn expand_untrack_pre_keys(clean_path: &str) -> Vec<String> {
        let mut pre_keys = vec![clean_path.to_string()];
        let p = Path::new(clean_path);
        if p.exists() {
            if let Ok(canon) = canonicalize_clean(p) {
                let c = clean_path_str(&canon.to_string_lossy());
                if !c.is_empty() && !path_list_contains(&pre_keys, &c) {
                    pre_keys.push(c);
                }
            }
        }
        pre_keys
    }

    fn set_untrack_workflow_state(clean_path: &str, stage: UntrackWorkflowStage, pre_keys: Vec<String>) {
        let key = clean_path_str(clean_path).to_ascii_lowercase();
        if key.is_empty() {
            return;
        }
        let mut lock = untrack_workflow_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        lock.insert(
            key,
            UntrackWorkflowState {
                clean_path: clean_path_str(clean_path),
                stage,
                pre_keys,
            },
        );
    }

    fn clear_untrack_workflow_state(clean_path: &str) {
        let mut lock = untrack_workflow_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        lock.retain(|_, st| !paths_refer_same(&st.clean_path, clean_path));
    }

    pub(super) fn has_active_untrack_workflows() -> bool {
        let lock = untrack_workflow_states()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        !lock.is_empty()
    }

    pub(super) fn advance_untrack_workflows_in_patrol(
        pending_tasks: &[GortexPendingTask],
        snapshot: &UntrackPatrolSnapshot<'_>,
    ) -> Vec<UntrackPatrolDispatch> {
        let mut dispatches = Vec::new();
        let mut to_remove = Vec::new();
        let mut waiting_msg_updates: Vec<(String, &'static str)> = Vec::new();

        {
            let mut lock = untrack_workflow_states()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            lock.retain(|_, st| {
                pending_tasks
                    .iter()
                    .any(|t| t.action == "untracking" && paths_refer_same(&t.path, &st.clean_path))
            });

            for (key, st) in lock.iter_mut() {
                let prev_waiting_daemon =
                    matches!(st.stage, UntrackWorkflowStage::WaitingDaemonReady { .. });
                match evaluate_untrack_patrol_step(st, snapshot) {
                    UntrackPatrolAction::None => {
                        if prev_waiting_daemon
                            && matches!(st.stage, UntrackWorkflowStage::WaitingNotIndexing { .. })
                        {
                            waiting_msg_updates.push((
                                st.clean_path.clone(),
                                "等待当前建图阶段结束后执行彻底 untrack...",
                            ));
                        }
                    }
                    UntrackPatrolAction::StartPurge {
                        started_for_cleanup,
                    } => {
                        waiting_msg_updates.push((
                            st.clean_path.clone(),
                            "正在执行 Gortex 数据库与配置清理命令...",
                        ));
                        dispatches.push(UntrackPatrolDispatch::StartPurge {
                            clean_path: st.clean_path.clone(),
                            started_for_cleanup,
                        });
                    }
                    UntrackPatrolAction::RetryStoreForget { forget_target } => {
                        dispatches.push(UntrackPatrolDispatch::RetryStoreForget {
                            clean_path: st.clean_path.clone(),
                            forget_target,
                        });
                    }
                    UntrackPatrolAction::FinalizeSuccess {
                        target_keys,
                        started_for_cleanup,
                    } => {
                        to_remove.push(key.clone());
                        dispatches.push(UntrackPatrolDispatch::FinalizeSuccess {
                            clean_path: st.clean_path.clone(),
                            target_keys,
                            started_for_cleanup,
                        });
                    }
                    UntrackPatrolAction::Fail {
                        error,
                        started_for_cleanup,
                    } => {
                        to_remove.push(key.clone());
                        dispatches.push(UntrackPatrolDispatch::Fail {
                            clean_path: st.clean_path.clone(),
                            error,
                            started_for_cleanup,
                        });
                    }
                }
            }

            for k in to_remove {
                lock.remove(&k);
            }
        }

        for (path, msg) in waiting_msg_updates {
            if Self::is_path_pending_action(&path, "untracking") {
                Self::upsert_pending_task(&path, "untracking", Some(msg.to_string()));
            }
        }

        dispatches
    }

    async fn run_untrack_cli_forget_chain(
        clean_path: &str,
        exe: &Path,
        daemon_projs: &[GortexProjectInfo],
        primary_target: &str,
        target_keys: &[String],
        in_config_now: bool,
        daemon_alive: bool,
    ) -> Result<(), String> {
        let in_daemon_now = daemon_alive
            && daemon_projs
                .iter()
                .any(|p| path_matches_any_key(&p.path, target_keys));
        let stop_gen = DAEMON_STOP_GENERATION.load(Ordering::SeqCst);
        let cancel_path = clean_path.to_string();
        let make_cancel = move || {
            let p = cancel_path.clone();
            move || {
                !GortexService::is_path_pending_action(&p, "untracking")
                    || DAEMON_STOP_GENERATION.load(Ordering::SeqCst) != stop_gen
            }
        };

        if !daemon_alive {
            if in_config_now {
                let (ok, stdout, stderr) = Self::run_gortex_cli_cancellable_capture(
                    exe,
                    &["untrack", primary_target, "--confirm"],
                    make_cancel(),
                )
                .await?;
                let outcome = match classify_gortex_untrack_cli_output(ok, &stdout, &stderr) {
                    UntrackCliOutcome::UnsupportedFlagOrCmd(_) => {
                        let (ok2, out2, err2) = Self::run_gortex_cli_cancellable_capture(
                            exe,
                            &["untrack", primary_target],
                            make_cancel(),
                        )
                        .await?;
                        classify_gortex_untrack_cli_output(ok2, &out2, &err2)
                    }
                    other => other,
                };
                match outcome {
                    UntrackCliOutcome::Blocked(msg) => {
                        return Err(format!("Gortex 离线 untrack 失败: {}", msg));
                    }
                    UntrackCliOutcome::Failed(msg)
                        if !msg.to_ascii_lowercase().contains("repository not found") =>
                    {
                        return Err(format!("Gortex 离线 untrack 失败: {}", msg));
                    }
                    _ => {}
                }
            }
            return Ok(());
        }

        let mut relay_candidates: Vec<String> = Vec::new();
        for dp in daemon_projs {
            if path_matches_any_key(&dp.path, target_keys) && Path::new(&dp.path).is_dir() {
                let c = clean_path_str(&dp.path);
                if !relay_candidates.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    relay_candidates.push(c);
                }
            }
        }
        for dp in daemon_projs {
            if !path_matches_any_key(&dp.path, target_keys) && Path::new(&dp.path).is_dir() {
                let c = clean_path_str(&dp.path);
                if !relay_candidates.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    relay_candidates.push(c);
                }
            }
        }
        for dp in daemon_projs {
            if path_matches_any_key(&dp.path, target_keys) {
                let c = clean_path_str(&dp.path);
                if !relay_candidates.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    relay_candidates.push(c);
                }
            }
        }

        let need_catalog_probe =
            !in_daemon_now && !in_config_now && !relay_candidates.is_empty() && Path::new(primary_target).is_absolute();
        if in_daemon_now || in_config_now || need_catalog_probe {
            let mut handled_by_forget = false;
            let mut last_forget_err: Option<String> = None;
            if (in_daemon_now || need_catalog_probe) && !relay_candidates.is_empty() {
                for relay in &relay_candidates {
                    let (ok, stdout, stderr) = Self::run_gortex_cli_cancellable_capture(
                        exe,
                        &[
                            "repos",
                            "forget",
                            primary_target,
                            "--index",
                            relay,
                            "--confirm",
                            "--format",
                            "json",
                        ],
                        make_cancel(),
                    )
                    .await?;
                    match classify_gortex_untrack_cli_output(ok, &stdout, &stderr) {
                        UntrackCliOutcome::Forgotten | UntrackCliOutcome::Untracked => {
                            handled_by_forget = true;
                            last_forget_err = None;
                            break;
                        }
                        UntrackCliOutcome::UnsupportedFlagOrCmd(_)
                        | UntrackCliOutcome::NotTracked
                        | UntrackCliOutcome::ConfigOnly => {
                            last_forget_err = None;
                            break;
                        }
                        UntrackCliOutcome::PreviewRequired => {
                            return Err("Gortex repos forget 需要 --confirm 确认，未能清理数据库。".to_string());
                        }
                        UntrackCliOutcome::Demoted => {
                            return Err("Gortex 返回了降级而非删除结果，未能清理数据库。".to_string());
                        }
                        UntrackCliOutcome::Blocked(msg) => {
                            return Err(format!("Gortex 无法彻底遗忘该项目: {}", msg));
                        }
                        UntrackCliOutcome::Failed(msg) => {
                            last_forget_err = Some(msg);
                            continue;
                        }
                    }
                }
            }

            if (in_daemon_now || in_config_now) && !handled_by_forget {
                let mut outcome = {
                    let (ok, stdout, stderr) = Self::run_gortex_cli_cancellable_capture(
                        exe,
                        &["untrack", primary_target, "--confirm", "--format", "json"],
                        make_cancel(),
                    )
                    .await?;
                    classify_gortex_untrack_cli_output(ok, &stdout, &stderr)
                };
                if matches!(outcome, UntrackCliOutcome::UnsupportedFlagOrCmd(_)) {
                    let (ok, stdout, stderr) = Self::run_gortex_cli_cancellable_capture(
                        exe,
                        &["untrack", primary_target, "--confirm"],
                        make_cancel(),
                    )
                    .await?;
                    outcome = classify_gortex_untrack_cli_output(ok, &stdout, &stderr);
                }
                if matches!(outcome, UntrackCliOutcome::UnsupportedFlagOrCmd(_)) {
                    let (ok, stdout, stderr) = Self::run_gortex_cli_cancellable_capture(
                        exe,
                        &["untrack", primary_target],
                        make_cancel(),
                    )
                    .await?;
                    outcome = classify_gortex_untrack_cli_output(ok, &stdout, &stderr);
                }

                match outcome {
                    UntrackCliOutcome::Demoted => {
                        return Err(
                            "Gortex 仅将该工作树降级为 automatic 模式，未能从数据库彻底删除；请检查 Gortex 版本或同家族主仓库后重试。"
                                .to_string(),
                        );
                    }
                    UntrackCliOutcome::PreviewRequired => {
                        return Err(
                            "Gortex untrack 仅返回了预览结果（需要 --confirm），未能删除数据库记录。"
                                .to_string(),
                        );
                    }
                    UntrackCliOutcome::Blocked(msg) | UntrackCliOutcome::Failed(msg) => {
                        if let Some(forget_err) = last_forget_err {
                            return Err(format!(
                                "Gortex 彻底 untrack 失败: {}（repos forget 尝试失败: {}）",
                                msg, forget_err
                            ));
                        }
                        return Err(format!("Gortex 彻底 untrack 失败: {}", msg));
                    }
                    UntrackCliOutcome::UnsupportedFlagOrCmd(msg) => {
                        return Err(format!("当前 Gortex CLI 不支持彻底 untrack 参数: {}", msg));
                    }
                    UntrackCliOutcome::Forgotten
                    | UntrackCliOutcome::Untracked
                    | UntrackCliOutcome::NotTracked
                    | UntrackCliOutcome::ConfigOnly => {}
                }
            }
        }
        Ok(())
    }

    pub(super) fn execute_untrack_purge_command(
        clean_path: &str,
        mut started_for_cleanup: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        let clean_path_owned = clean_path.to_string();
        Box::pin(async move {
            let clean_path = clean_path_owned.as_str();
            let pre_keys = Self::expand_untrack_pre_keys(clean_path);
        let install_root = Self::get_install_dir();
        let config_path = install_root.join("config").join("gortex").join("config.yaml");

        let Some(exe) = Self::get_managed_executable_path() else {
            Self::finish_untrack_project_failed(
                clean_path,
                "未检测到受管 Gortex，无法继续执行彻底 untrack。",
                started_for_cleanup,
            )
            .await;
            return;
        };
        let exe_str = exe.to_string_lossy().to_string();

        enum PurgeMutateResult {
            Cancelled,
            DeferToPatrol(UntrackWorkflowStage),
            Verify {
                primary_target: String,
                target_keys: Vec<String>,
                daemon_alive: bool,
                config_cleaned: bool,
            },
        }

        let mutate_res: Result<PurgeMutateResult, String> = async {
            let _op_guard = gortex_lifecycle_lock().lock().await;
            if !Self::is_path_pending_action(clean_path, "untracking") {
                Self::clear_untrack_workflow_state(clean_path);
                return Ok(PurgeMutateResult::Cancelled);
            }
            let _pause_guard = pause_reconcile();

            let (proc_running, proc_starting, _, _) = Self::get_daemon_detailed_status();
            let any_process_running =
                !Self::find_non_cli_gortex_pids().is_empty() || proc_running || proc_starting;
            Self::clear_tracked_status_cache();
            let (mut daemon_projs, _, mut daemon_alive, _) =
                if proc_starting && Self::query_daemon_probe_fast(&install_root).is_none() {
                    (Vec::new(), "starting".to_string(), false, None)
                } else if proc_running || proc_starting || any_process_running {
                    Self::query_daemon_tracked_details(&exe_str)
                } else {
                    (Vec::new(), "stopped".to_string(), false, None)
                };

            if !daemon_alive {
                if proc_starting {
                    return Ok(PurgeMutateResult::DeferToPatrol(
                        UntrackWorkflowStage::WaitingDaemonReady {
                            started_for_cleanup,
                        },
                    ));
                } else if any_process_running || proc_running {
                    return Err(
                        "检测到 Gortex 进程异常未响应，无法彻底清理数据库图谱；请先点击“重置接管”恢复服务后再执行 untrack。"
                            .to_string(),
                    );
                } else if has_gortex_database_files(&install_root) {
                    let exe_clone = exe.clone();
                    let root_clone = install_root.clone();
                    let (already_ready, _, _, _) = tokio::task::spawn_blocking(move || {
                        Self::prepare_or_spawn_daemon_locked(&exe_clone, &root_clone, false)
                    })
                    .await
                    .map_err(|e| format!("启动 Gortex daemon 进行清理失败: {}", e))??;
                    started_for_cleanup = true;
                    if already_ready || Self::query_daemon_probe_fast(&install_root).is_some() {
                        Self::clear_tracked_status_cache();
                        let (fresh_projs, _, fresh_alive, _) =
                            Self::query_daemon_tracked_details(&exe_str);
                        daemon_projs = fresh_projs;
                        daemon_alive = fresh_alive;
                    }
                    if !daemon_alive {
                        return Ok(PurgeMutateResult::DeferToPatrol(
                            UntrackWorkflowStage::WaitingDaemonReady {
                                started_for_cleanup: true,
                            },
                        ));
                    }
                }
            }

            if daemon_alive
                && daemon_projs.iter().any(|p| {
                    path_matches_any_key(&p.path, &pre_keys)
                        && matches!(p.status.as_str(), "indexing" | "identity_pending")
                })
            {
                return Ok(PurgeMutateResult::DeferToPatrol(
                    UntrackWorkflowStage::WaitingNotIndexing {
                        started_for_cleanup,
                    },
                ));
            }

            let config_paths = read_gortex_config_repo_paths(&config_path);
            let local_tracked = Self::get_tracked_projects();
            let (primary_target, target_keys) = Self::collect_untrack_targets(
                clean_path,
                &daemon_projs,
                &config_paths,
                &local_tracked,
            );
            Self::mark_untrack_suppressed(&target_keys, Duration::from_secs(600));

            let in_config_now = config_paths
                .iter()
                .any(|p| path_matches_any_key(p, &target_keys));
            Self::run_untrack_cli_forget_chain(
                clean_path,
                &exe,
                &daemon_projs,
                &primary_target,
                &target_keys,
                in_config_now,
                daemon_alive,
            )
            .await?;

            let mut config_cleaned = false;
            for key in &target_keys {
                if remove_project_from_gortex_config(&config_path, key)? {
                    config_cleaned = true;
                }
            }
            Ok(PurgeMutateResult::Verify {
                primary_target,
                target_keys,
                daemon_alive,
                config_cleaned,
            })
        }
        .await;

        match mutate_res {
            Ok(PurgeMutateResult::Cancelled) => {}
            Ok(PurgeMutateResult::DeferToPatrol(stage)) => {
                let msg = match stage {
                    UntrackWorkflowStage::WaitingDaemonReady { .. } => {
                        "等待 Gortex daemon 启动就绪后执行彻底 untrack..."
                    }
                    UntrackWorkflowStage::WaitingNotIndexing { .. } => {
                        "等待当前建图阶段结束后执行彻底 untrack..."
                    }
                    _ => "正在彻底清理 Gortex 数据库与项目接入配置...",
                };
                if Self::is_path_pending_action(clean_path, "untracking") {
                    Self::upsert_pending_task(clean_path, "untracking", Some(msg.to_string()));
                    Self::set_untrack_workflow_state(clean_path, stage, pre_keys);
                    Self::set_reconcile_followup_needed(true);
                    Self::clear_tracked_status_cache();
                    Self::broadcast_status_update_async();
                }
            }
            Ok(PurgeMutateResult::Verify {
                primary_target,
                target_keys,
                daemon_alive,
                config_cleaned,
            }) => {
                if config_cleaned && daemon_alive {
                    let _ = Self::run_gortex_cli_capture(
                        Duration::from_secs(15),
                        &exe,
                        &["daemon", "reload"],
                    )
                    .await;
                }
                if !daemon_alive {
                    let remaining_config = read_gortex_config_repo_paths(&config_path);
                    if remaining_config
                        .iter()
                        .any(|p| path_matches_any_key(p, &target_keys))
                    {
                        Self::finish_untrack_project_failed(
                            clean_path,
                            "彻底 untrack 未完成：Gortex config.yaml 中仍保留该项目（可能配置在 projects 节中，需手动移除）",
                            started_for_cleanup,
                        )
                        .await;
                        return;
                    }
                    Self::finalize_untrack_project_success(
                        clean_path,
                        &target_keys,
                        started_for_cleanup,
                    )
                    .await;
                    return;
                }

                if Self::is_path_pending_action(clean_path, "untracking") {
                    Self::upsert_pending_task(
                        clean_path,
                        "untracking",
                        Some("正在通过巡检确认 Gortex 数据库与配置彻底清理...".to_string()),
                    );
                    Self::set_untrack_workflow_state(
                        clean_path,
                        UntrackWorkflowStage::VerifyingPurge {
                            primary_target,
                            target_keys,
                            started_for_cleanup,
                            offline_config_only: false,
                            config_locked_ticks: 0,
                            store_protocol_err_ticks: 0,
                            store_residual_ticks: 0,
                            reforget_attempted: false,
                        },
                        pre_keys,
                    );
                    Self::set_reconcile_followup_needed(true);
                    let _ = super::reconcile::reconcile_tracks_once().await;
                    Self::clear_tracked_status_cache();
                    Self::broadcast_status_update_async();
                }
            }
            Err(err) => {
                Self::finish_untrack_project_failed(clean_path, &err, started_for_cleanup).await;
            }
        }
        })
    }

    pub(super) async fn retry_untrack_store_forget(clean_path: &str, forget_target: &str) {
        let Some(exe) = Self::get_managed_executable_path() else {
            return;
        };
        if !Self::is_path_pending_action(clean_path, "untracking") {
            return;
        }
        let exe_str = exe.to_string_lossy().to_string();
        let stop_gen = DAEMON_STOP_GENERATION.load(Ordering::SeqCst);
        let cancel_path = clean_path.to_string();
        let (daemon_projs, _, alive, _) = {
            Self::clear_tracked_status_cache();
            Self::query_daemon_tracked_details(&exe_str)
        };
        if !alive {
            return;
        }
        let mut relay_candidates: Vec<String> = Vec::new();
        for dp in &daemon_projs {
            if Path::new(&dp.path).is_dir() {
                let c = clean_path_str(&dp.path);
                if !relay_candidates.iter().any(|x| x.eq_ignore_ascii_case(&c)) {
                    relay_candidates.push(c);
                }
            }
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        if !Self::is_path_pending_action(clean_path, "untracking") {
            return;
        }
        for relay in &relay_candidates {
            let cp = cancel_path.clone();
            let _ = Self::run_gortex_cli_cancellable_capture(
                &exe,
                &[
                    "repos",
                    "forget",
                    forget_target,
                    "--index",
                    relay,
                    "--confirm",
                    "--format",
                    "json",
                ],
                move || {
                    !GortexService::is_path_pending_action(&cp, "untracking")
                        || DAEMON_STOP_GENERATION.load(Ordering::SeqCst) != stop_gen
                },
            )
            .await;
        }
    }

    pub(super) async fn finalize_untrack_project_success(
        clean_path: &str,
        target_keys: &[String],
        started_for_cleanup: bool,
    ) {
        let install_root = Self::get_install_dir();
        let config_path = install_root.join("config").join("gortex").join("config.yaml");
        let exe_str = Self::get_executable_path().to_string_lossy().to_string();

        let warnings_res: Result<Vec<String>, String> = async {
            let _op_guard = gortex_lifecycle_lock().lock().await;
            let _pause_guard = pause_reconcile();

            if started_for_cleanup {
                if let Err(stop_err) = Self::stop_daemon() {
                    warn!("清理完毕后停止临时 Gortex daemon 失败: {}", stop_err);
                }
                Self::clear_tracked_status_cache();
            }

            let mut tracked = Self::get_tracked_projects();
            let prev_len = tracked.len();
            tracked.retain(|p| !path_matches_any_key(p, target_keys));
            if tracked.len() != prev_len || Self::get_project_registry_path().is_file() {
                Self::save_tracked_projects(&tracked)?;
            }
            let _ = Self::update_app_config_and_sync(|cfg| {
                for key in target_keys {
                    cfg.remove_project_mcp_switch(key);
                }
            });

            let mut warnings = Vec::new();
            Self::cleanup_project_gortex_artifacts(
                &exe_str,
                target_keys,
                &install_root,
                true,
                &mut warnings,
            );
            for key in target_keys {
                invalidate_project_patrol_snapshots(key);
            }
            refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
            Ok(warnings)
        }
        .await;

        match warnings_res {
            Ok(warnings) => {
                Self::sync_app_config_handle_from_disk().await;
                let mut suppress = target_keys.to_vec();
                if !path_list_contains(&suppress, clean_path) {
                    suppress.push(clean_path.to_string());
                }
                Self::mark_untrack_suppressed(&suppress, Duration::from_secs(30));
                Self::clear_untrack_workflow_state(clean_path);
                Self::remove_pending_task(clean_path, Some("untracking"));
                if !warnings.is_empty() {
                    Self::set_task_notice(Some(format!(
                        "已彻底取消该项目的 Gortex track 并清理数据库，但部分项目接入配置需要处理。 {}",
                        warnings.join(" ")
                    )));
                }
                Self::clear_tracked_status_cache();
                Self::broadcast_status_update_async();
            }
            Err(err) => {
                Self::finish_untrack_project_failed_unlocked(clean_path, &err).await;
            }
        }
    }

    async fn finish_untrack_project_failed_unlocked(clean_path: &str, err: &str) {
        warn!("[Gortex Untrack] 后台清理失败 ({}): {}", clean_path, err);
        Self::mark_untrack_suppressed(&[clean_path.to_string()], Duration::from_secs(5));
        Self::clear_untrack_workflow_state(clean_path);
        Self::remove_pending_task(clean_path, Some("untracking"));
        Self::set_task_notice(Some(err.to_string()));
        Self::clear_tracked_status_cache();
        Self::broadcast_status_update_async();
    }

    pub(super) async fn finish_untrack_project_failed(
        clean_path: &str,
        err: &str,
        started_for_cleanup: bool,
    ) {
        if started_for_cleanup {
            let _op_guard = gortex_lifecycle_lock().lock().await;
            let _pause_guard = pause_reconcile();
            if let Err(stop_err) = Self::stop_daemon() {
                warn!("untrack 失败后停止临时 Gortex daemon 失败: {}", stop_err);
            }
        }
        Self::finish_untrack_project_failed_unlocked(clean_path, err).await;
    }

    pub async fn untrack_project(path_str: &str) -> Result<GortexOperationResponse, String> {
        let clean = clean_path_str(path_str);
        if clean.is_empty() {
            return Err("无效的项目路径".to_string());
        }

        let install_root = Self::get_install_dir();
        if Self::get_managed_executable_path().is_none() {
            if !Self::find_non_cli_gortex_pids().is_empty() {
                return Err(
                    "未检测到受管 Gortex，但仍有 Gortex 进程在运行，无法安全清理数据库；请先停止或安装 Gortex 后再执行 untrack。"
                        .to_string(),
                );
            }
            if has_gortex_database_files(&install_root) {
                return Err(
                    "未检测到受管 Gortex，但受管数据目录仍存在图谱数据库，无法彻底清理数据库残留；请先安装受管 Gortex 后再执行 untrack。"
                        .to_string(),
                );
            }
        }

        if Self::is_path_pending_action(&clean, "untracking") {
            return Ok(GortexOperationResponse {
                message: format!("该项目正在彻底 untrack 清理中，将自动确认完成: {}", clean),
                warnings: None,
            });
        }

        let mut init_keys = vec![clean.clone()];
        let p = Path::new(&clean);
        if p.exists() {
            if let Ok(canon) = canonicalize_clean(p) {
                let c = clean_path_str(&canon.to_string_lossy());
                if !c.is_empty() && !path_list_contains(&init_keys, &c) {
                    init_keys.push(c);
                }
            }
        }

        if Path::new(&clean).is_dir() {
            let (check_path, is_indexing, pre_admission_only) =
                Self::inspect_target_indexing_state(&clean).await?;
            if is_indexing {
                if pre_admission_only {
                    Self::mark_untrack_suppressed(&init_keys, Duration::from_secs(15));
                    Self::cancel_tracking_trigger_if_matching(&check_path);
                    Self::remove_pending_task(&check_path, Some("tracking"));

                    let config_path = install_root.join("config").join("gortex").join("config.yaml");
                    let in_cfg = {
                        let _op_guard = gortex_lifecycle_lock().lock().await;
                        read_gortex_config_repo_paths(&config_path)
                            .iter()
                            .any(|cp| path_matches_any_key(cp, &init_keys))
                    };
                    let accepted_store = if !in_cfg {
                        if let Some(exe) = Self::get_managed_executable_path() {
                            let install_clone = install_root.clone();
                            let keys_clone = init_keys.clone();
                            tokio::task::spawn_blocking(move || {
                                let exe_str = exe.to_string_lossy().to_string();
                                Self::is_track_accepted_in_daemon_or_store(
                                    &install_clone,
                                    &exe,
                                    &exe_str,
                                    &keys_clone,
                                )
                            })
                            .await
                            .unwrap_or(false)
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    let accepted_in_race = in_cfg || accepted_store;
                    if !accepted_in_race {
                        Self::set_task_notice(Some("已取消尚未入库的 Gortex track 任务。".to_string()));
                        Self::clear_tracked_status_cache();
                        Self::broadcast_status_update_async();
                        return Ok(GortexOperationResponse {
                            message: "已取消尚未入库的 Gortex track 任务。".to_string(),
                            warnings: None,
                        });
                    }
                } else {
                    return Err(format!(
                        "该项目正在建图中，建图完成前暂不可执行 untrack: {}",
                        clean
                    ));
                }
            }
        }
        Self::mark_untrack_suppressed(&init_keys, Duration::from_secs(600));
        Self::set_task_notice(None);
        Self::upsert_pending_task(
            &clean,
            "untracking",
            Some("正在彻底清理 Gortex 数据库与项目接入配置...".to_string()),
        );
        Self::set_reconcile_followup_needed(true);
        Self::clear_tracked_status_cache();

        let task_path = clean.clone();
        tokio::spawn(async move {
            Self::execute_untrack_background(&task_path).await;
        });
        Self::broadcast_status_update_async();

        Ok(GortexOperationResponse {
            message: "已触发彻底 untrack，正在后台清理数据库与项目接入配置并确认结果。".to_string(),
            warnings: None,
        })
    }

    async fn execute_untrack_background(clean_path: &str) {
        if !Self::is_path_pending_action(clean_path, "untracking") {
            return;
        }
        let install_root = Self::get_install_dir();
        if Self::get_managed_executable_path().is_none() {
            let res: Result<Vec<String>, String> = {
                let _op_guard = gortex_lifecycle_lock().lock().await;
                if !Self::is_path_pending_action(clean_path, "untracking") {
                    return;
                }
                let _pause_guard = pause_reconcile();
                Self::untrack_project_unmanaged_inner(clean_path).await
            };
            match res {
                Ok(target_keys) => {
                    Self::sync_app_config_handle_from_disk().await;
                    let mut suppress = target_keys;
                    if !path_list_contains(&suppress, clean_path) {
                        suppress.push(clean_path.to_string());
                    }
                    Self::mark_untrack_suppressed(&suppress, Duration::from_secs(30));
                    Self::clear_untrack_workflow_state(clean_path);
                    Self::remove_pending_task(clean_path, Some("untracking"));
                    Self::clear_tracked_status_cache();
                    Self::broadcast_status_update_async();
                }
                Err(err) => {
                    Self::finish_untrack_project_failed_unlocked(clean_path, &err).await;
                }
            }
            return;
        }

        let pre_keys = Self::expand_untrack_pre_keys(clean_path);
        let probe_state = tokio::task::spawn_blocking({
            let install_clone = install_root.clone();
            let pre_clone = pre_keys.clone();
            move || {
                let (proc_running, proc_starting, _, _) = Self::get_daemon_detailed_status();
                let any_process_running =
                    !Self::find_non_cli_gortex_pids().is_empty() || proc_running || proc_starting;
                if proc_starting && Self::query_daemon_probe_fast(&install_clone).is_none() {
                    return (true, false, false, false);
                }
                if let Some(probe) = Self::query_daemon_probe_fast(&install_clone) {
                    let indexing = probe.tracked_repos.iter().any(|r| {
                        path_matches_any_key(&r.path, &pre_clone)
                            && matches!(
                                normalize_probe_repo_status(&r.state),
                                "indexing" | "identity_pending"
                            )
                    });
                    return (false, true, indexing, any_process_running);
                }
                if proc_running || any_process_running {
                    let exe_str = Self::get_executable_path().to_string_lossy().to_string();
                    Self::clear_tracked_status_cache();
                    let (projs, _, alive, _) = Self::query_daemon_tracked_details(&exe_str);
                    let indexing = alive
                        && projs.iter().any(|p| {
                            path_matches_any_key(&p.path, &pre_clone)
                                && matches!(p.status.as_str(), "indexing" | "identity_pending")
                        });
                    return (proc_starting && !alive, alive, indexing, any_process_running);
                }
                (false, false, false, false)
            }
        })
        .await
        .unwrap_or((false, false, false, false));

        let (proc_starting, daemon_alive, target_indexing, any_process_running) = probe_state;
        if !daemon_alive {
            if proc_starting {
                Self::upsert_pending_task(
                    clean_path,
                    "untracking",
                    Some("等待 Gortex daemon 启动就绪后执行彻底 untrack...".to_string()),
                );
                Self::set_untrack_workflow_state(
                    clean_path,
                    UntrackWorkflowStage::WaitingDaemonReady {
                        started_for_cleanup: false,
                    },
                    pre_keys,
                );
                Self::set_reconcile_followup_needed(true);
                Self::broadcast_status_update_async();
                return;
            }
            if any_process_running {
                Self::finish_untrack_project_failed_unlocked(
                    clean_path,
                    "检测到 Gortex 进程异常未响应，无法彻底清理数据库图谱；请先点击“重置接管”恢复服务后再执行 untrack。",
                )
                .await;
                return;
            }
        } else if target_indexing {
            Self::upsert_pending_task(
                clean_path,
                "untracking",
                Some("等待当前建图阶段结束后执行彻底 untrack...".to_string()),
            );
            Self::set_untrack_workflow_state(
                clean_path,
                UntrackWorkflowStage::WaitingNotIndexing {
                    started_for_cleanup: false,
                },
                pre_keys,
            );
            Self::set_reconcile_followup_needed(true);
            Self::broadcast_status_update_async();
            return;
        }

        Self::execute_untrack_purge_command(clean_path, false).await;
    }

    async fn untrack_project_unmanaged_inner(clean_path: &str) -> Result<Vec<String>, String> {
        let install_root = Self::get_install_dir();
        let config_path = install_root.join("config").join("gortex").join("config.yaml");
        let any_process_running = !Self::find_non_cli_gortex_pids().is_empty();
        if any_process_running {
            return Err(
                "未检测到受管 Gortex，但仍有 Gortex 进程在运行，无法安全清理数据库；请先停止或安装 Gortex 后再执行 untrack。"
                    .to_string(),
            );
        }
        if has_gortex_database_files(&install_root) {
            return Err(
                "未检测到受管 Gortex，但受管数据目录仍存在图谱数据库，无法彻底清理数据库残留；请先安装受管 Gortex 后再执行 untrack。"
                    .to_string(),
            );
        }

        let config_paths = read_gortex_config_repo_paths(&config_path);
        let local_tracked = Self::get_tracked_projects();
        let (_primary_target, target_keys) =
            Self::collect_untrack_targets(clean_path, &[], &config_paths, &local_tracked);
        Self::mark_untrack_suppressed(&target_keys, Duration::from_secs(600));

        for key in &target_keys {
            let _ = remove_project_from_gortex_config(&config_path, key)?;
        }
        let remaining_config = read_gortex_config_repo_paths(&config_path);
        if remaining_config
            .iter()
            .any(|p| path_matches_any_key(p, &target_keys))
        {
            return Err(
                "彻底 untrack 未完成：Gortex config.yaml 中仍保留该项目（可能配置在 projects 节中，需手动移除）"
                    .to_string(),
            );
        }

        let mut tracked = Self::get_tracked_projects();
        let prev_len = tracked.len();
        tracked.retain(|p| !path_matches_any_key(p, &target_keys));
        if tracked.len() != prev_len || Self::get_project_registry_path().is_file() {
            Self::save_tracked_projects(&tracked)?;
        }
        let _ = Self::update_app_config_and_sync(|cfg| {
            for key in &target_keys {
                cfg.remove_project_mcp_switch(key);
            }
        });

        let exe_placeholder = install_root
            .join("bin")
            .join(GORTEX_EXECUTABLE_NAME)
            .to_string_lossy()
            .to_string();
        let mut warnings = Vec::new();
        Self::cleanup_project_gortex_artifacts(
            &exe_placeholder,
            &target_keys,
            &install_root,
            true,
            &mut warnings,
        );
        for key in &target_keys {
            invalidate_project_patrol_snapshots(key);
        }

        refresh_watch_enforcer_snapshots(&config_path, &Self::get_project_registry_path());
        if !warnings.is_empty() {
            Self::set_task_notice(Some(format!(
                "已清理该项目的本地 Gortex 记录，但部分项目接入配置需要处理。 {}",
                warnings.join(" ")
            )));
        }

        Ok(target_keys)
    }

    pub async fn register_user_path() -> Result<GortexOperationResponse, String> {
        if Self::get_managed_executable_path().is_none() {
            return Err("未检测到当前项目受管 Gortex，请先安装后再注册用户级 PATH".to_string());
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        tokio::task::spawn_blocking(move || -> Result<GortexOperationResponse, String> {
            let bin_dir = Self::managed_bin_dir();
            let changed = register_gortex_user_path(&bin_dir)?;
            Self::set_cached_user_path_status(true);
            Self::broadcast_status_update_async();
            let clean_dir = clean_path_str(&bin_dir.to_string_lossy());
            let message = if changed {
                format!("已注册当前项目 Gortex 用户级 PATH: {}", clean_dir)
            } else {
                format!("当前项目 Gortex 用户级 PATH 已存在: {}", clean_dir)
            };
            Ok(GortexOperationResponse {
                message,
                warnings: None,
            })
        })
        .await
        .map_err(|e| format!("注册用户级 PATH 任务执行失败: {}", e))?
    }

    pub async fn remove_user_path() -> Result<GortexOperationResponse, String> {
        let _op_guard = gortex_lifecycle_lock().lock().await;
        tokio::task::spawn_blocking(move || -> Result<GortexOperationResponse, String> {
            let bin_dir = Self::managed_bin_dir();
            let changed = remove_gortex_user_path(&bin_dir)?;
            Self::set_cached_user_path_status(false);
            Self::broadcast_status_update_async();
            let clean_dir = clean_path_str(&bin_dir.to_string_lossy());
            let message = if changed {
                format!("已移除当前项目 Gortex 用户级 PATH: {}", clean_dir)
            } else {
                format!("用户级 PATH 中未找到当前项目 Gortex 目录: {}", clean_dir)
            };
            Ok(GortexOperationResponse {
                message,
                warnings: None,
            })
        })
        .await
        .map_err(|e| format!("移除用户级 PATH 任务执行失败: {}", e))?
    }

    pub fn trust_codex() -> Result<GortexOperationResponse, String> {
        open_gortex_codex_trust_shell()?;
        Ok(GortexOperationResponse {
            message: "已打开 Codex 控制台，请在提示 Hooks need review 时选择 Trust all and continue 并按回车。".to_string(),
            warnings: None,
        })
    }

    pub async fn uninstall() -> Result<GortexOperationResponse, String> {
        TRACK_CANCEL_GENERATION.fetch_add(1, Ordering::SeqCst);
        DAEMON_STOP_GENERATION.fetch_add(1, Ordering::SeqCst);
        {
            let mut lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
            lock.retain(|t| t.action != "tracking");
        }
        let _op_guard = gortex_lifecycle_lock().lock().await;
        tokio::task::spawn_blocking(move || -> Result<GortexOperationResponse, String> {
            let (running, _) = Self::get_daemon_status();
            if running {
                return Err("Gortex daemon 正在运行，请先停止 daemon 后再卸载".to_string());
            }
            let _pause_guard = pause_reconcile();
            Self::cancel_daemon_ready_monitor();

            let install_root = Self::get_install_dir();
            let exe_str = Self::get_executable_path().to_string_lossy().to_string();
            let old_switches: Vec<String> = Self::read_app_config()
                .gortex_project_mcp_switches
                .into_keys()
                .collect();

            // 1. 调用后台全局“移除 MCP”功能：
            // 即使此前未点击“注册 MCP”，也全面清理 7 个平台的全局 MCP/提示词及全部项目级 MCP/.gortex 配置；
            // 本项目 Gortex 未设计 Hook，卸载流程不处理 Hook，也不触发 daemon reload。
            let (mut warnings, _) = Self::remove_mcp_global_locked(
                &install_root,
                &exe_str,
                false,
                true,
                &old_switches,
            )?;

            // 2. 移除当前用户 PATH 中受管 gortex\bin 条目（兼容不同大小写目录名）
            let mut bin_dirs = vec![install_root.join("bin")];
            for dir in Self::find_sibling_gortex_dirs() {
                let candidate = dir.join("bin");
                if !bin_dirs.contains(&candidate) {
                    bin_dirs.push(candidate);
                }
            }
            for bin_dir in bin_dirs {
                if query_gortex_user_path_status(&bin_dir).0 {
                    if let Err(e) = remove_gortex_user_path(&bin_dir) {
                        warnings.push(format!("移除用户 PATH 失败 ({}): {}", bin_dir.display(), e));
                    }
                }
            }
            Self::set_cached_user_path_status(false);

            // 3. 强制杀死系统内所有 gortex 相关进程（包括全部 gortex-bridge 桥接进程和全部 gortex.exe 进程），
            // 不管进程是否属于本项目，彻底释放文件占用并防止桥接断线重拉新进程。
            if let Err(e) = Self::force_kill_all_gortex_processes_for_uninstall(GORTEX_PROCESS_STOP_TIMEOUT) {
                warnings.push(e);
            }

            // 4. 清空本地 track 项目记录与状态缓存（含旧版 gortex-projects.json）
            let _ = Self::save_tracked_projects(&[]);
            let legacy_projects = crate::common::config::runtime_config_dir().join("gortex-projects.json");
            if legacy_projects.is_file() {
                let _ = fs::remove_file(&legacy_projects);
            }
            Self::clear_tracked_status_cache();
            Self::clear_active_task();
            {
                let mut lock = untrack_workflow_states()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                lock.clear();
            }
            {
                let mut lock = PENDING_TASKS.lock().unwrap_or_else(|e| e.into_inner());
                lock.clear();
            }
            {
                let mut lock = CACHED_VERSION.lock().unwrap_or_else(|e| e.into_inner());
                *lock = None;
            }

            // 5. 删除主程序 exe 同级目录下所有名为 gortex 的目录（不区分大小写，兼容 gortex / Gortex / GORTEX 等命名）
            let mut dirs_to_remove = Self::find_sibling_gortex_dirs();
            if install_root.is_dir() && !dirs_to_remove.contains(&install_root) {
                dirs_to_remove.push(install_root);
            }
            for dir in dirs_to_remove {
                if dir.is_dir() {
                    if let Err(e) = fs::remove_dir_all(&dir) {
                        warnings.push(format!("删除 Gortex 目录失败 ({}): {}", dir.display(), e));
                    }
                }
            }

            Ok(GortexOperationResponse {
                message: "Gortex 全平台与项目级 MCP、用户 PATH、全部 gortex/gortex-bridge 进程、项目记录及同级 gortex 目录已彻底清理；其他 MCP 和项目源码保留。".to_string(),
                warnings: if warnings.is_empty() { None } else { Some(warnings) },
            })
        })
        .await
        .map_err(|e| format!("卸载任务执行失败: {}", e))?
    }
}
