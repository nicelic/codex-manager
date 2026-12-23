use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::integrations::{
    gortex_embedded_prompt_docs_for_language, GORTEX_REQUIRED_PROMPT_FILE,
    GORTEX_TASK_TRACKING_RULE_EN, GORTEX_TASK_TRACKING_RULE_ZH,
};
use super::service::GortexService;
use super::prompt_language::{
    doc_enabled_by_key, is_all_prompt_doc_keys_enabled, prompt_doc_filename,
    prompt_doc_key_from_name, read_prompt_config_readonly, PromptLanguage,
};
use crate::common::process::is_pid_alive;
use crate::common::windows::{
    canonicalize_clean, canonicalize_or_clean, clean_path_str, get_user_profile_dir,
    strip_windows_verbatim_prefix,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeCliArgs {
    pub gortex_exe: String,
    pub agent: String,
    pub cwd: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterceptKind {
    WorkspaceRepos,
    WorkspaceInfo,
    ActiveProject,
    ResourceRepos,
    ResourceWorkspace,
    ResourceActiveProject,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InventoryRepo {
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TrackedInventory {
    pub repos: Vec<InventoryRepo>,
    pub projects: BTreeMap<String, Vec<String>>,
    pub active_project: String,
    pub workspaces: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BridgeRuntimePaths {
    pub install_root: PathBuf,
    pub socket_path: PathBuf,
    pub config_yaml_path: PathBuf,
    pub env_vars: Vec<(String, String)>,
}

#[derive(Debug, Deserialize)]
struct DaemonHandshakeAck {
    ok: bool,
    #[serde(default)]
    error_code: String,
    #[serde(default)]
    error_msg: String,
    #[serde(default)]
    session_id: String,
}

#[derive(Debug, Deserialize)]
struct DaemonControlResponse {
    ok: bool,
    #[serde(default)]
    error_code: String,
    #[serde(default)]
    error_msg: String,
    #[serde(default)]
    result: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct DaemonProbeRepo {
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub path: String,
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub prefix: String,
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub name: String,
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub workspace: String,
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub project: String,
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub state: String,
}

#[derive(Debug, Clone, Deserialize, Default, PartialEq, Eq)]
pub struct DaemonProbeResult {
    #[serde(default, deserialize_with = "super::types::deserialize_null_default")]
    pub tracked_repos: Vec<DaemonProbeRepo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonProbeOutcome {
    Ready(DaemonProbeResult),
    TransientNotReady(String),
    ProtocolError(String),
}

#[derive(Debug)]
enum RelayEvent {
    FromClient(String),
    ClientEof,
    FromDaemon(u64, String),
    DaemonClosed(u64),
}

pub fn parse_bridge_args(args: &[String]) -> BridgeCliArgs {
    let mut parsed = BridgeCliArgs {
        gortex_exe: String::new(),
        agent: String::new(),
        cwd: String::new(),
    };
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--gortex" && i + 1 < args.len() {
            parsed.gortex_exe = args[i + 1].clone();
            i += 1;
        } else if args[i] == "--agent" && i + 1 < args.len() {
            parsed.agent = args[i + 1].clone();
            i += 1;
        } else if args[i] == "--cwd" && i + 1 < args.len() {
            parsed.cwd = args[i + 1].clone();
            i += 1;
        }
        i += 1;
    }
    parsed
}

fn normalize_cmp_path(p: &Path) -> String {
    let clean = clean_path_str(&canonicalize_or_clean(p).to_string_lossy());
    if cfg!(target_os = "windows") {
        clean.to_ascii_lowercase()
    } else {
        clean
    }
}

pub fn is_host_program_directory(p: &Path) -> bool {
    let normalized = clean_path_str(&p.to_string_lossy())
        .replace('/', "\\")
        .to_ascii_lowercase();
    let host_markers = [
        r"\programs\antigravity",
        r"\microsoft vs code",
        r"\appdata\local\programs\",
        r"\.antigravity",
        r"\.codex",
        r"\.cursor",
        r"\.gemini",
        r"\.claude",
        r"\.opencode",
        r"\.vscode",
        r"\windows\system32",
    ];
    if host_markers
        .iter()
        .any(|marker| normalized.contains(marker) || normalized.ends_with(marker.trim_end_matches('\\')))
    {
        return true;
    }
    normalized == r"\usr\bin" || normalized == r"\bin" || normalized == r"c:\windows"
}

pub fn is_ambiguous_or_host_directory(p: &Path) -> bool {
    let s = p.to_string_lossy().trim().to_string();
    if s.is_empty() || !p.is_dir() || p.parent().is_none() || is_host_program_directory(p) {
        return true;
    }

    let candidate_norm = normalize_cmp_path(p);
    let profile_norm = normalize_cmp_path(&get_user_profile_dir());
    if !profile_norm.is_empty() && candidate_norm == profile_norm {
        return true;
    }
    if let Ok(home) = std::env::var("HOME") {
        let home_path = PathBuf::from(home.trim());
        if !home.trim().is_empty() && normalize_cmp_path(&home_path) == candidate_norm {
            return true;
        }
    }
    false
}

pub fn path_is_same_or_inside(child: &Path, parent: &Path) -> bool {
    let c = normalize_cmp_path(child);
    let p = normalize_cmp_path(parent);
    if c.is_empty() || p.is_empty() {
        return false;
    }
    if c == p {
        return true;
    }
    let sep = if cfg!(target_os = "windows") { '\\' } else { '/' };
    let trimmed_p = p.trim_end_matches(['\\', '/']);
    let prefix = format!("{}{}", trimmed_p, sep);
    c.starts_with(&prefix)
}

pub fn is_cwd_covered_or_contained(cwd: &Path, tracked_paths: &[String]) -> bool {
    tracked_paths.iter().any(|raw| {
        let clean = clean_path_str(raw);
        if clean.is_empty() {
            return false;
        }
        let repo_path = Path::new(&clean);
        path_is_same_or_inside(cwd, repo_path) || path_is_same_or_inside(repo_path, cwd)
    })
}

pub fn collect_candidate_cwd(explicit_cwd: &str) -> Option<PathBuf> {
    let clean_valid_dir = |raw: &str| -> Option<PathBuf> {
        let cleaned = clean_path_str(raw);
        if cleaned.is_empty() {
            return None;
        }
        let p = PathBuf::from(&cleaned);
        if is_ambiguous_or_host_directory(&p) {
            return None;
        }
        Some(canonicalize_clean(&p).unwrap_or_else(|_| strip_windows_verbatim_prefix(&p)))
    };

    if let Some(found) = clean_valid_dir(explicit_cwd) {
        return Some(found);
    }

    for key in [
        "ANTIGRAVITY_WORKSPACE",
        "WORKSPACE_FOLDER",
        "WORKSPACE_DIR",
        "PROJECT_DIR",
        "WORKSPACE",
        "CODEX_PROJECT_ROOT",
    ] {
        if let Ok(val) = std::env::var(key) {
            if let Some(found) = clean_valid_dir(&val) {
                return Some(found);
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        let raw = cwd.to_string_lossy().to_string();
        if let Some(found) = clean_valid_dir(&raw) {
            return Some(found);
        }
    }

    None
}

fn derive_repo_display_name(name: &str, prefix: &str, path: &str) -> String {
    if !prefix.trim().is_empty() {
        return prefix.trim().to_string();
    }
    if !name.trim().is_empty() {
        return name.trim().to_string();
    }
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "repo".to_string())
}

pub fn load_config_yaml_inventory(config_yaml_path: &Path) -> TrackedInventory {
    let mut inv = TrackedInventory::default();
    let content = match fs::read_to_string(config_yaml_path) {
        Ok(c) => c,
        Err(_) => return inv,
    };
    let doc: serde_yaml::Value = match serde_yaml::from_str(&content) {
        Ok(d) => d,
        Err(_) => return inv,
    };
    let root = match doc.as_mapping() {
        Some(m) => m,
        None => return inv,
    };

    let get_str = |m: &serde_yaml::Mapping, key: &str| -> String {
        m.get(serde_yaml::Value::String(key.to_string()))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    inv.active_project = get_str(root, "active_project");
    let mut workspaces = BTreeSet::new();
    let mut seen_paths = HashSet::new();

    if let Some(repos_seq) = root
        .get(serde_yaml::Value::String("repos".to_string()))
        .and_then(|v| v.as_sequence())
    {
        for item in repos_seq {
            if let Some(m) = item.as_mapping() {
                let raw_path = get_str(m, "path");
                let clean_path = clean_path_str(&raw_path);
                if clean_path.is_empty() {
                    continue;
                }
                let norm = clean_path.to_ascii_lowercase();
                let raw_name = get_str(m, "name");
                let ws = get_str(m, "workspace");
                let proj = get_str(m, "project");
                if !ws.is_empty() {
                    workspaces.insert(ws.clone());
                }
                if seen_paths.insert(norm) {
                    inv.repos.push(InventoryRepo {
                        name: derive_repo_display_name(&raw_name, "", &clean_path),
                        path: clean_path,
                        workspace: (!ws.is_empty()).then_some(ws),
                        project: (!proj.is_empty()).then_some(proj),
                        state: None,
                    });
                }
            }
        }
    }

    if let Some(projs_map) = root
        .get(serde_yaml::Value::String("projects".to_string()))
        .and_then(|v| v.as_mapping())
    {
        for (k, v) in projs_map {
            let proj_name = k.as_str().unwrap_or("").trim().to_string();
            if proj_name.is_empty() {
                continue;
            }
            let mut members = Vec::new();
            if let Some(proj_obj) = v.as_mapping() {
                if let Some(repos_seq) = proj_obj
                    .get(serde_yaml::Value::String("repos".to_string()))
                    .and_then(|r| r.as_sequence())
                {
                    for item in repos_seq {
                        if let Some(m) = item.as_mapping() {
                            let clean_path = clean_path_str(&get_str(m, "path"));
                            if clean_path.is_empty() {
                                continue;
                            }
                            let raw_name = get_str(m, "name");
                            let repo_name = derive_repo_display_name(&raw_name, "", &clean_path);
                            members.push(repo_name.clone());

                            let norm = clean_path.to_ascii_lowercase();
                            if seen_paths.insert(norm) {
                                let ws = get_str(m, "workspace");
                                let item_proj = get_str(m, "project");
                                let effective_proj = if !item_proj.is_empty() {
                                    Some(item_proj)
                                } else {
                                    Some(proj_name.clone())
                                };
                                if !ws.is_empty() {
                                    workspaces.insert(ws.clone());
                                }
                                inv.repos.push(InventoryRepo {
                                    name: repo_name,
                                    path: clean_path,
                                    workspace: (!ws.is_empty()).then_some(ws),
                                    project: effective_proj,
                                    state: None,
                                });
                            }
                        }
                    }
                }
            }
            inv.projects.insert(proj_name, members);
        }
    }

    inv.workspaces = workspaces.into_iter().collect();
    inv
}

fn resolve_bridge_runtime_paths(exe_path: &Path) -> BridgeRuntimePaths {
    let managed = GortexService::get_managed_env_vars(exe_path);
    let mut map: BTreeMap<String, String> = managed.into_iter().collect();

    for key in [
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "GORTEX_DAEMON_SOCKET",
        "GORTEX_DAEMON_PIDFILE",
        "GORTEX_DAEMON_LOGFILE",
        "GORTEX_DAEMON_STATEFILE",
        "GORTEX_INDEX_WORKERS",
        "GORTEX_RECONCILE_INTERVAL",
        "GORTEX_DAEMON_IDLE_TIMEOUT",
    ] {
        if let Ok(existing) = std::env::var(key) {
            if !existing.trim().is_empty() {
                map.insert(key.to_string(), existing.trim().to_string());
            }
        }
    }

    let socket_path = PathBuf::from(
        map.get("GORTEX_DAEMON_SOCKET")
            .cloned()
            .unwrap_or_default(),
    );
    let install_root = socket_path
        .parent()
        .and_then(|p| p.parent())
        .map(PathBuf::from)
        .unwrap_or_else(GortexService::get_install_dir);
    let xdg_config = map
        .get("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| install_root.join("config"));
    let config_yaml_path = xdg_config.join("gortex").join("config.yaml");

    BridgeRuntimePaths {
        install_root,
        socket_path,
        config_yaml_path,
        env_vars: map.into_iter().collect(),
    }
}

pub(crate) fn load_tracked_inventory(
    socket_path: Option<&Path>,
    config_yaml_path: &Path,
    use_projects_json_fallback: bool,
) -> TrackedInventory {
    let mut cfg_inv = load_config_yaml_inventory(config_yaml_path);
    let probe_repos = socket_path
        .and_then(|sock| query_daemon_probe(sock).ok())
        .map(|p| p.tracked_repos)
        .unwrap_or_default();

    let mut by_norm: BTreeMap<String, InventoryRepo> = BTreeMap::new();
    let mut workspaces: BTreeSet<String> = cfg_inv.workspaces.iter().cloned().collect();

    for r in cfg_inv.repos.drain(..) {
        let norm = r.path.to_ascii_lowercase();
        by_norm.insert(norm, r);
    }

    for pr in probe_repos {
        let clean = clean_path_str(&pr.path);
        if clean.is_empty() {
            continue;
        }
        let norm = clean.to_ascii_lowercase();
        let name = derive_repo_display_name(&pr.name, &pr.prefix, &clean);
        let ws = (!pr.workspace.trim().is_empty()).then_some(pr.workspace.trim().to_string());
        if let Some(ref w) = ws {
            workspaces.insert(w.clone());
        }
        let proj = (!pr.project.trim().is_empty()).then_some(pr.project.trim().to_string());
        let st = (!pr.state.trim().is_empty()).then_some(pr.state.trim().to_string());

        if let Some(existing) = by_norm.get_mut(&norm) {
            if !pr.prefix.trim().is_empty() || !pr.name.trim().is_empty() {
                existing.name = name;
            }
            if existing.workspace.is_none() {
                existing.workspace = ws;
            }
            if existing.project.is_none() {
                existing.project = proj;
            }
            existing.state = st;
        } else {
            by_norm.insert(
                norm,
                InventoryRepo {
                    name,
                    path: clean,
                    workspace: ws,
                    project: proj,
                    state: st,
                },
            );
        }
    }

    if use_projects_json_fallback {
        let local_projects_json = config_yaml_path
            .parent()
            .and_then(|p| p.parent())
            .map(|cfg| cfg.join("projects.json"));
        let local_exists = local_projects_json.as_ref().map(|p| p.is_file()).unwrap_or(false);
        let mut fallback_paths: Vec<String> = local_projects_json
            .as_ref()
            .filter(|p| p.is_file())
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("projects")?.as_array().cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| x.as_str().map(clean_path_str))
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if !local_exists && by_norm.is_empty() {
            fallback_paths = GortexService::get_tracked_projects();
        }
        for clean in fallback_paths {
            let clean = clean_path_str(&clean);
            if clean.is_empty() {
                continue;
            }
            let norm = clean.to_ascii_lowercase();
            let name = derive_repo_display_name("", "", &clean);
            by_norm.entry(norm).or_insert_with(|| InventoryRepo {
                name,
                path: clean,
                workspace: None,
                project: None,
                state: None,
            });
        }
    }

    let mut repos: Vec<InventoryRepo> = by_norm.into_values().collect();
    repos.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));

    TrackedInventory {
        repos,
        projects: cfg_inv.projects,
        active_project: cfg_inv.active_project,
        workspaces: workspaces.into_iter().collect(),
    }
}

pub fn json_rpc_id_key(id: &Value) -> Option<String> {
    if id.is_null() {
        return None;
    }
    serde_json::to_string(id).ok()
}

pub const GORTEX_MCP_INITIALIZE_INSTRUCTIONS: &str = "Gortex MCP 强制使用引导：全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认；1. 使用 Gortex MCP 之前，必须先使用宿主原生只读工具完整读取目标项目下的 `.gortex/使用gortex-mcp前必读内容.md`；`.gortex/` 目录已经具备各个检索、精读、分析、改码的完整命令需求，首次调用各业务门面（`search`/`read`/`edit`/`refactor`/`change`/`relations`/`trace`/`analyze`）前必须先读对应 `.gortex/<门面名>.md` 分文档，严禁跳过分文档猜参；2. 严禁在终端运行任何 `gortex` CLI 命令，绝对不能使用 `gortex --help` / `gortex -help` / `gortex <子命令> --help` / `gortex call`；3. 代码探测、精读、分析与编辑必须全程使用 Gortex MCP 闭环，避免与宿主原生读写/搜索/编辑工具混用；原生工具仅用于读取 `.gortex/` 规范、直接读取 Gortex 输出截断/落盘文件、以及编译/测试/运行调试与 Git 操作（调试中读改源码仍须回到 MCP）；4. 禁用 `explore`、`view`、`analyze(kind:\"help\")`、`search(ast, detector:\"help\")` 及空转 `capabilities`（仅严格对照分文档仍报错时，对单个报错操作调一次 `capabilities(detail:\"schema\")`）；5. 多仓/`unbound_global` 先调 `workspace.repos` 锁 `repo` 前缀，同会话切换已 `track` 项目无需重复读取 `.gortex/`。";

pub const GORTEX_MCP_INITIALIZE_INSTRUCTIONS_EN: &str = "Gortex MCP mandatory guidance: the entire workflow (including all tool calls, file reads/writes, and terminal commands) must use UTF-8 encoding, and using any other encoding or format requires explicit user confirmation in advance; 1. Before using Gortex MCP, you must first use a host native read-only tool to read `.gortex/before-using-gortex-mcp.md` in the target project completely; the `.gortex/` directory already contains the complete command requirements for search, close reading, analysis, and editing, so before the first call to each business facade (`search`/`read`/`edit`/`refactor`/`change`/`relations`/`trace`/`analyze`) you must first read its matching `.gortex/<facade>.md` subdocument and never skip the subdocument to guess parameters; 2. Never run any `gortex` CLI command in a terminal; absolutely do not use `gortex --help` / `gortex -help` / `gortex <subcommand> --help` / `gortex call`; 3. Code discovery, close reading, analysis, and editing must stay within the Gortex MCP closed loop and avoid mixing with host native read/write/search/edit tools; native tools are only for reading `.gortex/` rules, directly reading Gortex truncated/spill files, and compile/test/runtime debugging and Git operations (reading/editing tracked source during debugging must still return to MCP); 4. Disable `explore`, `view`, `analyze(kind:\"help\")`, `search(ast, detector:\"help\")`, and empty `capabilities` probes (only when strictly checking the subdocument still errors may you call `capabilities(detail:\"schema\")` once for that single failing operation); 5. In multi-repository/`unbound_global` mode, first call `workspace.repos` to lock the `repo` prefix; switching to another tracked project in the same session does not require re-reading `.gortex/`.";

/// 受桥接层报错拦截与模板自愈保护的 11 个业务门面（对应 10 份母本 `.md`，刻意排除纯自省工具 `capabilities`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolErrorTarget {
    Edit,
    Refactor,
    Read,
    Search,
    Analyze,
    Relations,
    Trace,
    Change,
    Workspace,
    WorkspaceAdmin,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeRewriteKind {
    Instructions,
    ToolsList,
    ToolErrorHint(ToolErrorTarget),
}

/// 第 1 步（原子热加载语言与开关缓存）：
/// `gortex-bridge` 与主管理程序同属一个二进制，共用 `config.yaml`。
/// 桥接通过 `(file_len, mtime)` 元数据快照**只读**热加载 `(gortex_prompt_language, gortex_prompt_doc_switches)`：
/// - 元数据未变时零磁盘 IO 直接复用缓存；
/// - 语言或开关变更后下一次 `initialize` / `tools/list` / `tools/call` 原子切换，避免同响应中英混拼；
/// - `config.yaml` 缺失或不可解析时绝不写盘，只回退到默认 `(English, 全 10 个逻辑 ID)`。
#[derive(Debug, Default)]
struct BridgePromptSwitchCache {
    config_sig: Option<(u64, u128)>,
    prompt_language: PromptLanguage,
    enabled_docs: BTreeSet<String>,
    initialized: bool,
}

fn config_file_stat_sig(path: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

pub fn load_cached_bridge_prompt_state() -> (PromptLanguage, BTreeSet<String>) {
    static CACHE: OnceLock<Mutex<BridgePromptSwitchCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BridgePromptSwitchCache::default()));
    let cfg_path = crate::common::config::default_config_path();
    let cur_sig = config_file_stat_sig(&cfg_path);

    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.initialized && guard.config_sig == cur_sig {
        return (guard.prompt_language, guard.enabled_docs.clone());
    }

    let (prompt_language, enabled) = read_prompt_config_readonly(&cfg_path);

    guard.config_sig = cur_sig;
    guard.prompt_language = prompt_language;
    guard.enabled_docs = enabled.clone();
    guard.initialized = true;
    (prompt_language, enabled)
}

pub fn load_cached_bridge_prompt_docs() -> BTreeSet<String> {
    load_cached_bridge_prompt_state().1
}

pub fn cached_bridge_prompt_language() -> PromptLanguage {
    load_cached_bridge_prompt_state().0
}

/// 第 2 步（工具与提示词文档映射）：
/// 将 11 个业务门面严格映射到其所属的 `.gortex/*.md` 开关文件名，保证“UI 不勾选 ->
/// 桥接侧不引用该 `.md` 且不注入该工具的纠偏模板”，避免出现“空指不存在文档”的问题。
fn tool_error_target_doc_name(target: ToolErrorTarget) -> &'static str {
    match target {
        ToolErrorTarget::Edit => "edit.md",
        ToolErrorTarget::Refactor => "refactor.md",
        ToolErrorTarget::Read => "read.md",
        ToolErrorTarget::Search => "search.md",
        ToolErrorTarget::Analyze => "analyze.md",
        ToolErrorTarget::Relations => "relations.md",
        ToolErrorTarget::Trace => "trace.md",
        ToolErrorTarget::Change => "change.md",
        ToolErrorTarget::Workspace | ToolErrorTarget::WorkspaceAdmin => GORTEX_REQUIRED_PROMPT_FILE,
        ToolErrorTarget::Session => "其他.md",
    }
}

fn tool_error_target_name(target: ToolErrorTarget) -> &'static str {
    match target {
        ToolErrorTarget::Edit => "edit",
        ToolErrorTarget::Refactor => "refactor",
        ToolErrorTarget::Read => "read",
        ToolErrorTarget::Search => "search",
        ToolErrorTarget::Analyze => "analyze",
        ToolErrorTarget::Relations => "relations",
        ToolErrorTarget::Trace => "trace",
        ToolErrorTarget::Change => "change",
        ToolErrorTarget::Workspace => "workspace",
        ToolErrorTarget::WorkspaceAdmin => "workspace_admin",
        ToolErrorTarget::Session => "session",
    }
}

fn is_prompt_doc_enabled_opt(
    doc_name: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> bool {
    let Some(set) = enabled_docs else {
        return true;
    };
    if let Some(key) = prompt_doc_key_from_name(doc_name) {
        doc_enabled_by_key(set, key)
    } else {
        set.contains(doc_name)
    }
}

fn is_all_prompt_docs_enabled_opt(enabled_docs: Option<&BTreeSet<String>>) -> bool {
    match enabled_docs {
        None => true,
        Some(set) => is_all_prompt_doc_keys_enabled(set),
    }
}

fn classify_tool_error_target(tool_name: &str) -> Option<ToolErrorTarget> {
    match tool_name {
        "edit" => Some(ToolErrorTarget::Edit),
        "refactor" => Some(ToolErrorTarget::Refactor),
        "read" => Some(ToolErrorTarget::Read),
        "search" => Some(ToolErrorTarget::Search),
        "analyze" => Some(ToolErrorTarget::Analyze),
        "relations" => Some(ToolErrorTarget::Relations),
        "trace" => Some(ToolErrorTarget::Trace),
        "change" => Some(ToolErrorTarget::Change),
        "workspace" => Some(ToolErrorTarget::Workspace),
        "workspace_admin" => Some(ToolErrorTarget::WorkspaceAdmin),
        "session" => Some(ToolErrorTarget::Session),
        // `capabilities` 仅包含 3 个扁平自省字段，刻意不进入报错纠偏拦截（保留原样透传）。
        _ => None,
    }
}

/// 第 3 步（从内置母本原样抽取各命令完整基准模板）：
/// 读取当前语言目录中编译期嵌入的 Gortex 母本，抽取每个门面的
/// `完整基准调用模板（工具：`xxx`...）` 区块并原样返回：
/// - 只返回出错工具自身的完整模板列表，绝不混入其他工具或整篇参数字典；
/// - 母本 `gortex/relations.md`（6 条）与 `gortex/analyze.md`（7 条）保持作者精简后的原样内容，不自行增改；
/// - 以后用户只需维护 `gortex/*.md` 母本并重新编译，桥接报错模板自动同步更新，无需人工二次复制。
///
/// [母本同步审查必读]
/// 1. 编译期绑定：当前语言从 `gortex/gortex母本提示词/中文` 或 `gortex/gortex母本提示词/English` 内嵌；修改任一母本后必须重新编译 exe（并在生产环境执行移除/重注册或重启桥接进程）才会生效；
/// 2. 审查强扫描义务：后期任何人或 AI 审查/分析本文件模板与纠偏逻辑时，**必须先完整读取根目录 `gortex/*.md` 原始母本，并核对 `prompt_language.rs` 的中英文文件名映射**，逐一核对：
///    - 本函数标题/终止边界（`"完整基准调用模板"` + ``（工具：`{tool}` `` 与 `` `operation` ``/`参数说明`/`### `/`## `/`---`）是否仍能完整命中母本；
///    - 下方 `gortex_tool_override_description_for_docs`、`rewrite_edit_tool_schema`、`build_tool_error_hint_with_docs` 中硬编码的 `Contract:` / Schema / 红线提示是否仍与最新 `gortex/*.md` 一致；
/// 3. 文件名变更必报：若提示词文件名、特殊英文文件名或映射表发生变化，审查时必须明确列出受影响代码引用并提醒 AI 先同步文件名；
/// 4. 差异必报原则：一旦发现代码内硬编码契约、抽取规则或已编译提示词与 `gortex/*.md` 母本存在任何陈旧或不一致之处，**必须在审查总结中明确列出变化与差异点**，严禁默不作声跳过。
pub fn extract_benchmark_templates_block(md_text: &str, tool_name: &str) -> Option<String> {
    let normalized = md_text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let zh_needle = format!("（工具：`{}`", tool_name);
    let en_needle = format!("(tool: `{}`", tool_name);
    let start_idx = lines
        .iter()
        .position(|line| {
            let has_heading = line.contains("完整基准调用模板")
                || line.contains("Complete baseline template");
            let has_tool = line.contains(&zh_needle) || line.contains(&en_needle);
            has_heading && has_tool
        })?;

    let mut end_idx = lines.len();
    for (offset, line) in lines[start_idx + 1..].iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("`operation`")
            || trimmed.starts_with("参数说明")
            || trimmed.starts_with("Parameter notes")
            || trimmed.starts_with("### ")
            || trimmed.starts_with("## ")
            || trimmed.starts_with("---")
        {
            end_idx = start_idx + 1 + offset;
            break;
        }
    }

    while end_idx > start_idx + 1 && lines[end_idx - 1].trim().is_empty() {
        end_idx -= 1;
    }
    if end_idx <= start_idx + 1 {
        return None;
    }
    Some(lines[start_idx..end_idx].join("\n"))
}

fn cached_benchmark_templates_for_language(
    language: PromptLanguage,
) -> &'static BTreeMap<&'static str, String> {
    static ZH_TEMPLATES: OnceLock<BTreeMap<&'static str, String>> = OnceLock::new();
    static EN_TEMPLATES: OnceLock<BTreeMap<&'static str, String>> = OnceLock::new();
    let templates = match language {
        PromptLanguage::Chinese => &ZH_TEMPLATES,
        PromptLanguage::English => &EN_TEMPLATES,
    };
    templates.get_or_init(|| {
        let docs: BTreeMap<String, String> = gortex_embedded_prompt_docs_for_language(language)
            .into_iter()
            .map(|(name, bytes)| (name, String::from_utf8_lossy(&bytes).to_string()))
            .collect();

        let targets = [
            ToolErrorTarget::Edit,
            ToolErrorTarget::Refactor,
            ToolErrorTarget::Read,
            ToolErrorTarget::Search,
            ToolErrorTarget::Analyze,
            ToolErrorTarget::Relations,
            ToolErrorTarget::Trace,
            ToolErrorTarget::Change,
            ToolErrorTarget::Workspace,
            ToolErrorTarget::WorkspaceAdmin,
            ToolErrorTarget::Session,
        ];

        let mut out = BTreeMap::new();
        for target in targets {
            let logical_name = tool_error_target_doc_name(target);
            let doc_name = prompt_doc_key_from_name(logical_name)
                .and_then(|key| prompt_doc_filename(language, key))
                .unwrap_or(logical_name);
            let tool_name = tool_error_target_name(target);
            if let Some(md_text) = docs.get(doc_name) {
                if let Some(block) = extract_benchmark_templates_block(md_text, tool_name) {
                    out.insert(tool_name, block);
                }
            }
        }
        out
    })
}

pub fn get_benchmark_templates_for_tool_in_language(
    language: PromptLanguage,
    tool_name: &str,
) -> Option<&'static str> {
    cached_benchmark_templates_for_language(language)
        .get(tool_name)
        .map(String::as_str)
}

pub fn get_benchmark_templates_for_tool(tool_name: &str) -> Option<&'static str> {
    get_benchmark_templates_for_tool_in_language(cached_bridge_prompt_language(), tool_name)
}

/// Classify MCP discovery/handshake and guarded tool calls whose responses may be rewritten by the bridge.
/// 默认视图（视为 10 份提示词全开，保留给已有无参单测使用）。
pub fn classify_outbound_mcp_rewrite(val: &Value) -> Option<(String, HandshakeRewriteKind)> {
    classify_outbound_mcp_rewrite_with_docs(val, None)
}

/// 开关绑定版请求分类：
/// 仅当目标工具对应的 `.md` 提示词处于启用状态时才登记 `ToolErrorHint` 拦截；
/// 未勾选的文档在 `tools/call` 报错时原样透传上游响应，不追加 `[Gortex 纠偏]` 与禁用文档引用。
pub fn classify_outbound_mcp_rewrite_with_docs(
    val: &Value,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<(String, HandshakeRewriteKind)> {
    let method = val.get("method").and_then(|v| v.as_str())?;
    let id_k = val.get("id").and_then(json_rpc_id_key)?;
    match method {
        "initialize" | "server/discover" => Some((id_k, HandshakeRewriteKind::Instructions)),
        "tools/list" => Some((id_k, HandshakeRewriteKind::ToolsList)),
        "tools/call" => {
            let tool_name = val
                .get("params")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())?;
            let target = classify_tool_error_target(tool_name)?;
            if !is_prompt_doc_enabled_opt(tool_error_target_doc_name(target), enabled_docs) {
                return None;
            }
            Some((id_k, HandshakeRewriteKind::ToolErrorHint(target)))
        }
        _ => None,
    }
}

pub fn extract_initialize_request_id_key(val: &Value) -> Option<String> {
    match classify_outbound_mcp_rewrite(val) {
        Some((id_k, HandshakeRewriteKind::Instructions)) => Some(id_k),
        _ => None,
    }
}

fn extract_live_state_suffix(existing: &str) -> Option<&str> {
    let idx = existing.find("Live state for this connection:")?;
    let tail = existing[idx..].trim();
    if tail.is_empty() {
        None
    } else {
        Some(tail)
    }
}

/// 第 4 步（握手引导与 UI 开关联动）：
/// 根据当前语言与已启用的逻辑文档 ID 动态生成 `initialize.instructions`：
/// - 全选或 `None` 时返回完整基线（`GORTEX_MCP_INITIALIZE_INSTRUCTIONS` / `_EN`）并追加同语言 Todo 规范；
/// - 取消某业务门面文档时，不再要求模型去读不存在的 `.gortex/<门面名>.md`；
/// - 取消必读文档或全不选时，移除不存在的必读/目录要求，仅保留底层 MCP 闭环、UTF-8 与禁 CLI `--help` 约束。
///
/// [母本同步审查必读]
/// 中文与英文模板须与根目录 `gortex/*.md`、双语母本目录及 `prompt_language.rs` 文件名映射保持一致；
/// 若特殊文件名变化，审查时必须显式提出并同步本函数与下方工具描述。
fn build_mcp_initialize_instructions_english(
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    if is_all_prompt_docs_enabled_opt(enabled_docs) {
        return format!("{}\n\n{}", GORTEX_MCP_INITIALIZE_INSTRUCTIONS_EN, GORTEX_TASK_TRACKING_RULE_EN);
    }
    let Some(enabled) = enabled_docs else {
        return format!("{}\n\n{}", GORTEX_MCP_INITIALIZE_INSTRUCTIONS_EN, GORTEX_TASK_TRACKING_RULE_EN);
    };

    let required_enabled = is_prompt_doc_enabled_opt("required", Some(enabled));
    let any_doc_enabled = super::prompt_language::PROMPT_DOC_KEYS
        .iter()
        .any(|&key| doc_enabled_by_key(enabled, key));
    let enabled_facades: Vec<String> = [
        "search",
        "read",
        "edit",
        "refactor",
        "change",
        "relations",
        "trace",
        "analyze",
    ]
    .into_iter()
    .filter(|&key| doc_enabled_by_key(enabled, key))
    .map(|name| format!("`{}`", name))
    .collect();

    let required_name = prompt_doc_filename(PromptLanguage::English, "required")
        .unwrap_or("before-using-gortex-mcp.md");
    let step_one = if required_enabled && !enabled_facades.is_empty() {
        format!(
            "1. Before using Gortex MCP, you must first use a host native read-only tool to read `.gortex/{required_name}` in the target project completely; for enabled subdocuments ({}), read their matching `.gortex/<facade>.md` completely before the first call to that facade, and never skip enabled subdocuments to guess parameters;",
            enabled_facades.join("/")
        )
    } else if required_enabled {
        format!(
            "1. Before using Gortex MCP, you must first use a host native read-only tool to read `.gortex/{required_name}` in the target project completely, and never skip the document to guess parameters;"
        )
    } else if !enabled_facades.is_empty() {
        format!(
            "1. Before the first call to a business facade with an enabled subdocument ({}), first use a host native read-only tool to read the matching `.gortex/<facade>.md` subdocument, and never skip enabled subdocuments to guess parameters;",
            enabled_facades.join("/")
        )
    } else {
        "1. No project prompt documents are enabled; pass parameters strictly according to the tool Schema;".to_string()
    };

    let allow_docs = if !any_doc_enabled {
        "directly reading Gortex truncated/spill files, and compile/test/runtime debugging and Git operations (reading/editing tracked source during debugging must still return to MCP)"
    } else {
        "reading enabled `.gortex/` rules, directly reading Gortex truncated/spill files, and compile/test/runtime debugging and Git operations (reading/editing tracked source during debugging must still return to MCP)"
    };

    let step_four = if !any_doc_enabled {
        "4. Disable `explore`, `view`, `analyze(kind:\"help\")`, `search(ast, detector:\"help\")`, and empty `capabilities` probes (only after an error may you call `capabilities(detail:\"schema\")` once for that single failing operation);"
    } else {
        "4. Disable `explore`, `view`, `analyze(kind:\"help\")`, `search(ast, detector:\"help\")`, and empty `capabilities` probes (only when strictly checking enabled subdocuments still errors may you call `capabilities(detail:\"schema\")` once for that single failing operation);"
    };

    let step_five = if !any_doc_enabled {
        "5. In multi-repository/`unbound_global` mode, first call `workspace.repos` to lock the `repo` prefix."
    } else {
        "5. In multi-repository/`unbound_global` mode, first call `workspace.repos` to lock the `repo` prefix; switching to another tracked project in the same session does not require re-reading already-loaded `.gortex/` documents."
    };

    let base = format!(
        "Gortex MCP mandatory guidance: the entire workflow (including all tool calls, file reads/writes, and terminal commands) must use UTF-8 encoding, and using any other encoding or format requires explicit user confirmation in advance; {step_one} 2. Never run any `gortex` CLI command in a terminal; absolutely do not use `gortex --help` / `gortex -help` / `gortex <subcommand> --help` / `gortex call`; 3. Code discovery, close reading, analysis, and editing must stay within the Gortex MCP closed loop and avoid mixing with host native read/write/search/edit tools; native tools are only for {allow_docs}; {step_four} {step_five}"
    );
    format!("{base}\n\n{}", GORTEX_TASK_TRACKING_RULE_EN)
}

pub fn build_mcp_initialize_instructions_for_language(
    language: PromptLanguage,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    if matches!(language, PromptLanguage::English) {
        return build_mcp_initialize_instructions_english(enabled_docs);
    }
    if is_all_prompt_docs_enabled_opt(enabled_docs) {
        return format!("{}\n\n{}", GORTEX_MCP_INITIALIZE_INSTRUCTIONS, GORTEX_TASK_TRACKING_RULE_ZH);
    }
    let Some(enabled) = enabled_docs else {
        return format!("{}\n\n{}", GORTEX_MCP_INITIALIZE_INSTRUCTIONS, GORTEX_TASK_TRACKING_RULE_ZH);
    };

    let required_enabled = is_prompt_doc_enabled_opt("required", Some(enabled));
    let any_doc_enabled = super::prompt_language::PROMPT_DOC_KEYS
        .iter()
        .any(|&key| doc_enabled_by_key(enabled, key));
    let enabled_facades: Vec<String> = [
        "search",
        "read",
        "edit",
        "refactor",
        "change",
        "relations",
        "trace",
        "analyze",
    ]
    .into_iter()
    .filter(|&key| doc_enabled_by_key(enabled, key))
    .map(|name| format!("`{}`", name))
    .collect();

    let required_name = prompt_doc_filename(PromptLanguage::Chinese, "required")
        .unwrap_or(GORTEX_REQUIRED_PROMPT_FILE);
    let step_one = if required_enabled && !enabled_facades.is_empty() {
        format!(
            "1. 使用 Gortex MCP 之前，必须先使用宿主原生只读工具完整读取目标项目下的 `.gortex/{required_name}`；已启用的分文档（{}）在首次调用对应门面前须先完整读取对应 `.gortex/<门面名>.md`，严禁跳过已启用分文档猜参；",
            enabled_facades.join("/")
        )
    } else if required_enabled {
        format!(
            "1. 使用 Gortex MCP 之前，必须先使用宿主原生只读工具完整读取目标项目下的 `.gortex/{required_name}`，严禁跳过文档猜参；"
        )
    } else if !enabled_facades.is_empty() {
        format!(
            "1. 首次调用已启用分文档对应的业务门面（{}）前，须先使用宿主原生只读工具读取对应的 `.gortex/<门面名>.md` 分文档，严禁跳过已启用分文档猜参；",
            enabled_facades.join("/")
        )
    } else {
        "1. 未启用项目提示词文档，请直接严格按工具 Schema 传参；".to_string()
    };

    let allow_docs = if !any_doc_enabled {
        "直接读取 Gortex 输出截断/落盘文件、以及编译/测试/运行调试与 Git 操作（调试中读改源码仍须回到 MCP）"
    } else {
        "读取已启用的 `.gortex/` 规范、直接读取 Gortex 输出截断/落盘文件、以及编译/测试/运行调试与 Git 操作（调试中读改源码仍须回到 MCP）"
    };

    let step_four = if !any_doc_enabled {
        "4. 禁用 `explore`、`view`、`analyze(kind:\"help\")`、`search(ast, detector:\"help\")` 及空转 `capabilities`（仅报错后对单个报错操作调一次 `capabilities(detail:\"schema\")`）；"
    } else {
        "4. 禁用 `explore`、`view`、`analyze(kind:\"help\")`、`search(ast, detector:\"help\")` 及空转 `capabilities`（仅严格对照已启用分文档仍报错时，对单个报错操作调一次 `capabilities(detail:\"schema\")`）；"
    };

    let step_five = if !any_doc_enabled {
        "5. 多仓/`unbound_global` 先调 `workspace.repos` 锁 `repo` 前缀。"
    } else {
        "5. 多仓/`unbound_global` 先调 `workspace.repos` 锁 `repo` 前缀，同会话切换已 `track` 项目无需重复读取已加载的 `.gortex/` 文档。"
    };

    let base = format!(
        "Gortex MCP 强制使用引导：全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认；{}2. 严禁在终端运行任何 `gortex` CLI 命令，绝对不能使用 `gortex --help` / `gortex -help` / `gortex <子命令> --help` / `gortex call`；3. 代码探测、精读、分析与编辑必须全程使用 Gortex MCP 闭环，避免与宿主原生读写/搜索/编辑工具混用；原生工具仅用于{}；{}{}",
        step_one, allow_docs, step_four, step_five
    );
    format!("{base}\n\n{}", GORTEX_TASK_TRACKING_RULE_ZH)
}

pub fn build_mcp_initialize_instructions(enabled_docs: Option<&BTreeSet<String>>) -> String {
    build_mcp_initialize_instructions_for_language(cached_bridge_prompt_language(), enabled_docs)
}

pub fn inject_mcp_initialize_instructions(raw_line: &str) -> Option<String> {
    inject_mcp_initialize_instructions_with_docs(raw_line, None)
}

pub fn inject_mcp_initialize_instructions_with_docs(
    raw_line: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    inject_mcp_initialize_instructions_for_language(
        cached_bridge_prompt_language(),
        raw_line,
        enabled_docs,
    )
}

pub fn inject_mcp_initialize_instructions_for_language(
    language: PromptLanguage,
    raw_line: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    let mut resp: Value = serde_json::from_str(raw_line).ok()?;
    let result = resp.get_mut("result")?.as_object_mut()?;
    if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return None;
    }
    let existing = result
        .get("instructions")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let expected = build_mcp_initialize_instructions_for_language(language, enabled_docs);
    let next = if let Some(live_tail) = extract_live_state_suffix(&existing) {
        format!("{}\n\n{}", expected, live_tail)
    } else {
        expected
    };
    if existing == next {
        return None;
    }
    result.insert("instructions".to_string(), Value::String(next));
    serde_json::to_string(&resp).ok()
}

macro_rules! gortex_desc {
    ($prefix:expr) => {
        concat!(
            $prefix,
            ".gortex/ 目录已具备完整命令需求，严禁跳过文档猜参。分析与编辑全程使用 MCP 避免与原生工具混用，截断/落盘直接用原生只读工具读取，编译测试调试用原生工具；全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认；严禁使用 gortex --help / gortex -help / gortex <子命令> --help。"
        )
    };
}

macro_rules! gortex_neutral_desc {
    ($prefix:expr) => {
        concat!(
            $prefix,
            "分析与编辑全程使用 MCP 避免与原生工具混用，截断/落盘直接用原生只读工具读取，编译测试调试用原生工具；全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认；严禁使用 gortex --help / gortex -help / gortex <子命令> --help。"
        )
    };
}

macro_rules! gortex_desc_en {
    ($prefix:expr) => {
        concat!(
            $prefix,
            " The .gortex/ directory already contains the complete command requirements; never skip the documentation to guess parameters. Keep analysis and editing inside the MCP closed loop and avoid mixing with native tools; read truncated/spill files directly with a native read-only tool and use native tools for compilation/tests/debugging; the entire workflow (including all tool calls, file reads/writes, and terminal commands) must use UTF-8 encoding, and using any other encoding or format requires explicit user confirmation in advance; never run gortex --help / gortex -help / gortex <subcommand> --help."
        )
    };
}

macro_rules! gortex_neutral_desc_en {
    ($prefix:expr) => {
        concat!(
            $prefix,
            " Keep analysis and editing inside the MCP closed loop and avoid mixing with native tools; read truncated/spill files directly with a native read-only tool and use native tools for compilation/tests/debugging; the entire workflow (including all tool calls, file reads/writes, and terminal commands) must use UTF-8 encoding, and using any other encoding or format requires explicit user confirmation in advance; never run gortex --help / gortex -help / gortex <subcommand> --help."
        )
    };
}

/// 第 5 步（`tools/list` 描述与 UI 开关绑定）：
/// - 对应 `.md` 已启用：保留 `.gortex/<name>.md` 强制先读提示与完整精简 Contract；
/// - 对应 `.md` 未启用：仅保留工具本身的通用中立描述（MCP 能力仍可用），不引用不存在的 `.gortex/*.md`、
///   也不附带该文档特有的模板契约；`workspace`/`workspace_admin`/`session`/`capabilities` 同步按必读与 `other` 开关裁剪。
///
/// [母本同步审查必读]
/// 本函数内 `search` / `read` / `edit` / `refactor` 的中英文 `Contract:` 摘要为硬编码文本。
/// 后续分析或审查此处时，必须同步对照根目录 `gortex/*.md`、`gortex/gortex母本提示词/中文`、`gortex/gortex母本提示词/English`
/// 以及 `prompt_language.rs` 文件名映射；若参数、模板或特殊文件名变化，必须在分析总结中明确列出需同步更新处。
fn gortex_tool_override_description_english(
    name: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let required_on = is_prompt_doc_enabled_opt("required", enabled_docs);
    let other_on = is_prompt_doc_enabled_opt("other", enabled_docs);

    match name {
        "search" if is_prompt_doc_enabled_opt("search", enabled_docs) => gortex_desc_en!(
            "Search code and assets according to the target project's .gortex/search.md (read this document before the first call). Contract: text/symbols/files use options:{repo:'<repo>',path:'rel/dir'} (NO '<repo>/' in symbols/files options.path); winnow/ast use options:{repo:'<repo>',path_prefix:'<repo>/rel/dir'}; artifacts/completion FORBID options.repo/project."
        )
        .to_string(),
        "search" => gortex_neutral_desc_en!("Search code, symbols, files, and knowledge assets.").to_string(),

        "read" if is_prompt_doc_enabled_opt("read", enabled_docs) => gortex_desc_en!(
            "Close-read files and symbol source according to the target project's .gortex/read.md (read this document before the first call). Contract: file={operation:'file',target:{file:'<repo>/path'},options:{offset:1,limit:60},context:{compress_bodies:false}} (omit output.format, NO options.repo); source={operation:'source',target:{symbol:'<repo>/path::Sym'},context:{compress_bodies:false},output:{format:'json',max_bytes:52000}}; symbols={operation:'symbols',target:{symbols:['<repo>/path::Sym']},options:{include_source:true},output:{format:'json',max_bytes:52000}}; editing_context={operation:'editing_context',target:{file:'<repo>/path'},context:{compress_bodies:false},output:{format:'json',max_bytes:52000}}; summary={operation:'summary',target:{file:'<repo>/path'},options:{repo:'<repo>'}}. Note: max_bytes never truncates file content/source body."
        )
        .to_string(),
        "read" => gortex_neutral_desc_en!("Read file contents, symbol source, editing context, and symbol history.").to_string(),

        "edit" if is_prompt_doc_enabled_opt("edit", enabled_docs) => gortex_desc_en!(
            "Edit code and files according to the target project's .gortex/edit.md (read this document before the first call). Contract: file={operation:'file',target:{file:'<repo>/path'},match,replacement,guard?:{expected_occurrences},options?:{base_sha,replace_all}}; symbol={operation:'symbol',target:{symbol:'<repo>/path::Sym'},match,replacement,options?:{base_sha}}; write={operation:'write',target:{file:'<repo>/path'},content,options?:{base_sha}}; batch={operation:'batch',changes:[{op:'edit_file',path,old_string,new_string,replace_all?}|{op:'edit_symbol',id,old_source,new_source}|{op:'move_file',source,destination,expected_sha256?}|{op:'delete_file',path,expected_sha256?}],options?:{transaction_id,status_only},commit_evidence?} (NO target/match/replacement/null in batch). FORBIDDEN: top-level old_string/new_string/op, options.repo/project/workspace."
        )
        .to_string(),
        "edit" => gortex_neutral_desc_en!("Edit source and files by file, symbol, or atomic batch transaction.").to_string(),

        "refactor" if is_prompt_doc_enabled_opt("refactor", enabled_docs) => gortex_desc_en!(
            "Perform semantic refactoring and safe deletion according to the target project's .gortex/refactor.md (read this document before the first call). Contract: rename={operation:'rename',target:{symbol:'<repo>/path::Sym'},new_name}; move={operation:'move',target:{symbol:'<repo>/path::Sym'},destination:'<repo>/path'}; delete={operation:'delete',target:{symbol:'<repo>/path::Sym'}}. FORBIDDEN: options.repo."
        )
        .to_string(),
        "refactor" => gortex_neutral_desc_en!("Perform symbol renaming, safe deletion, and semantic refactoring.").to_string(),

        "change" if is_prompt_doc_enabled_opt("change", enabled_docs) => gortex_desc_en!(
            "Assess change impact and verify write receipts according to the target project's .gortex/change.md (read this document before the first call)."
        )
        .to_string(),
        "change" => gortex_neutral_desc_en!("Assess change blast radius, signature compatibility, and write receipts.").to_string(),

        "relations" if is_prompt_doc_enabled_opt("relations", enabled_docs) => gortex_desc_en!(
            "Query symbol callers, references, and dependencies according to the target project's .gortex/relations.md (read this document before the first call)."
        )
        .to_string(),
        "relations" => gortex_neutral_desc_en!("Query symbol callers, references, inheritance, and dependencies.").to_string(),

        "trace" if is_prompt_doc_enabled_opt("trace", enabled_docs) => gortex_desc_en!(
            "Trace call chains and data flow according to the target project's .gortex/trace.md (read this document before the first call)."
        )
        .to_string(),
        "trace" => gortex_neutral_desc_en!("Trace cross-function call paths, data flow, taint, and control flow.").to_string(),

        "analyze" if is_prompt_doc_enabled_opt("analyze", enabled_docs) => gortex_desc_en!(
            "Run graph analysis according to the target project's .gortex/analyze.md (read this document before the first call; pass a valid kind explicitly, never pass kind:\"help\" or omit kind)."
        )
        .to_string(),
        "analyze" => gortex_neutral_desc_en!(
            "Run static graph analysis and architecture metrics (pass a valid kind explicitly; never pass kind:\"help\" or omit kind)."
        )
        .to_string(),

        "workspace" | "workspace_admin" => {
            if required_on {
                gortex_desc_en!("Call according to the target project's .gortex/before-using-gortex-mcp.md rules.").to_string()
            } else {
                gortex_neutral_desc_en!("Inspect workspace repository state and manage project indexes.").to_string()
            }
        }
        "session" => match (required_on, other_on) {
            (true, true) => gortex_desc_en!("Call according to the target project's .gortex/before-using-gortex-mcp.md (and .gortex/other.md) rules.").to_string(),
            (false, true) => gortex_desc_en!("Call according to the target project's .gortex/other.md rules.").to_string(),
            (true, false) => gortex_desc_en!("Call according to the target project's .gortex/before-using-gortex-mcp.md rules.").to_string(),
            (false, false) => gortex_neutral_desc_en!("Manage session mode locks and workflow phases.").to_string(),
        },
        "capabilities" => {
            let any_doc_on = enabled_docs
                .map(|s| {
                    super::prompt_language::PROMPT_DOC_KEYS
                        .iter()
                        .any(|&key| doc_enabled_by_key(s, key))
                })
                .unwrap_or(true);
            if other_on {
                "Fallback single-operation Schema introspection only after strictly checking .gortex/*.md still produces a parameter validation error (see .gortex/other.md; pass detail:\"schema\"); the .gortex/ directory already contains the complete command requirements, so never probe at startup or replace documentation, and never run gortex --help / gortex -help / gortex <subcommand> --help.".to_string()
            } else if any_doc_on {
                "Fallback single-operation Schema introspection only after strictly checking enabled .gortex/*.md still produces a parameter validation error (pass detail:\"schema\"); never probe at startup or replace documentation, and never run gortex --help / gortex -help / gortex <subcommand> --help.".to_string()
            } else {
                "Use only after a tool parameter error to query one exact operation Schema (pass domain, operation, detail:\"schema\"); never probe at startup, and never run gortex --help / gortex -help / gortex <subcommand> --help.".to_string()
            }
        }
        _ => {
            if required_on {
                gortex_desc_en!("Before calling, first use a host native read-only tool to read the target project's .gortex/before-using-gortex-mcp.md rules.").to_string()
            } else {
                gortex_neutral_desc_en!("Before calling, confirm that parameters match the target tool Schema.").to_string()
            }
        }
    }
}

fn gortex_tool_override_description_for_language(
    language: PromptLanguage,
    name: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    if matches!(language, PromptLanguage::English) {
        return gortex_tool_override_description_english(name, enabled_docs);
    }
    let required_on = is_prompt_doc_enabled_opt("required", enabled_docs);
    let other_on = is_prompt_doc_enabled_opt("other", enabled_docs);

    match name {
        "search" if is_prompt_doc_enabled_opt("search", enabled_docs) => gortex_desc!(
            "按目标项目 .gortex/search.md 规范检索代码与资产（首次调用前必读该文档）。Contract: text/symbols/files use options:{repo:'<repo>',path:'rel/dir'} (NO '<repo>/' in symbols/files options.path); winnow/ast use options:{repo:'<repo>',path_prefix:'<repo>/rel/dir'}; artifacts/completion FORBID options.repo/project."
        )
        .to_string(),
        "search" => gortex_neutral_desc!("检索代码、符号、文件与知识资产。").to_string(),

        "read" if is_prompt_doc_enabled_opt("read", enabled_docs) => gortex_desc!(
            "按目标项目 .gortex/read.md 规范精读文件与符号源码（首次调用前必读该文档）。Contract: file={operation:'file',target:{file:'<repo>/path'},options:{offset:1,limit:60},context:{compress_bodies:false}} (omit output.format, NO options.repo); source={operation:'source',target:{symbol:'<repo>/path::Sym'},context:{compress_bodies:false},output:{format:'json',max_bytes:52000}}; symbols={operation:'symbols',target:{symbols:['<repo>/path::Sym']},options:{include_source:true},output:{format:'json',max_bytes:52000}}; editing_context={operation:'editing_context',target:{file:'<repo>/path'},context:{compress_bodies:false},output:{format:'json',max_bytes:52000}}; summary={operation:'summary',target:{file:'<repo>/path'},options:{repo:'<repo>'}}. Note: max_bytes never truncates file content/source body."
        )
        .to_string(),
        "read" => gortex_neutral_desc!("精读文件内容、符号源码、编辑上下文与符号历史。").to_string(),

        "edit" if is_prompt_doc_enabled_opt("edit", enabled_docs) => gortex_desc!(
            "按目标项目 .gortex/edit.md 规范修改代码与文件（首次调用前必读该文档）。Contract: file={operation:'file',target:{file:'<repo>/path'},match,replacement,guard?:{expected_occurrences},options?:{base_sha,replace_all}}; symbol={operation:'symbol',target:{symbol:'<repo>/path::Sym'},match,replacement,options?:{base_sha}}; write={operation:'write',target:{file:'<repo>/path'},content,options?:{base_sha}}; batch={operation:'batch',changes:[{op:'edit_file',path,old_string,new_string,replace_all?}|{op:'edit_symbol',id,old_source,new_source}|{op:'move_file',source,destination,expected_sha256?}|{op:'delete_file',path,expected_sha256?}],options?:{transaction_id,status_only},commit_evidence?} (NO target/match/replacement/null in batch). FORBIDDEN: top-level old_string/new_string/op, options.repo/project/workspace."
        )
        .to_string(),
        "edit" => gortex_neutral_desc!("按文件、符号或原子事务批量修改源码与文件。").to_string(),

        "refactor" if is_prompt_doc_enabled_opt("refactor", enabled_docs) => gortex_desc!(
            "按目标项目 .gortex/refactor.md 规范执行语义重构与安全删除（首次调用前必读该文档）。Contract: rename={operation:'rename',target:{symbol:'<repo>/path::Sym'},new_name}; move={operation:'move',target:{symbol:'<repo>/path::Sym'},destination:'<repo>/path'}; delete={operation:'delete',target:{symbol:'<repo>/path::Sym'}}. FORBIDDEN: options.repo."
        )
        .to_string(),
        "refactor" => gortex_neutral_desc!("执行符号重命名、安全删除与语义重构。").to_string(),

        "change" if is_prompt_doc_enabled_opt("change", enabled_docs) => {
            gortex_desc!("按目标项目 .gortex/change.md 规范评估变更影响与校验回执（首次调用前必读该文档）。")
                .to_string()
        }
        "change" => gortex_neutral_desc!("评估变更影响范围、签名兼容性与写操作回执。").to_string(),

        "relations" if is_prompt_doc_enabled_opt("relations", enabled_docs) => {
            gortex_desc!("按目标项目 .gortex/relations.md 规范查询符号调用、引用与依赖关系（首次调用前必读该文档）。")
                .to_string()
        }
        "relations" => gortex_neutral_desc!("查询符号调用方、引用点、继承与依赖关系。").to_string(),

        "trace" if is_prompt_doc_enabled_opt("trace", enabled_docs) => {
            gortex_desc!("按目标项目 .gortex/trace.md 规范追踪调用链与数据流（首次调用前必读该文档）。")
                .to_string()
        }
        "trace" => gortex_neutral_desc!("追踪跨函数调用路径、数据流、污点与控制流。").to_string(),

        "analyze" if is_prompt_doc_enabled_opt("analyze", enabled_docs) => {
            gortex_desc!("按目标项目 .gortex/analyze.md 规范执行图谱分析（首次调用前必读该文档；必须显式传有效 kind，严禁传 kind:\"help\" 或省略 kind）。")
                .to_string()
        }
        "analyze" => {
            gortex_neutral_desc!("执行静态图谱分析与架构度量（必须显式传有效 kind，严禁传 kind:\"help\" 或省略 kind）。")
                .to_string()
        }

        "workspace" | "workspace_admin" => {
            if required_on {
                gortex_desc!("按目标项目 .gortex/使用gortex-mcp前必读内容.md 规范调用。").to_string()
            } else {
                gortex_neutral_desc!("查询工作区仓库状态与项目索引管理。").to_string()
            }
        }
        "session" => match (required_on, other_on) {
            (true, true) => {
                gortex_desc!("按目标项目 .gortex/使用gortex-mcp前必读内容.md（及 .gortex/其他.md）规范调用。")
                    .to_string()
            }
            (false, true) => gortex_desc!("按目标项目 .gortex/其他.md 规范调用。").to_string(),
            (true, false) => {
                gortex_desc!("按目标项目 .gortex/使用gortex-mcp前必读内容.md 规范调用。").to_string()
            }
            (false, false) => gortex_neutral_desc!("管理会话模式锁与工作流阶段。").to_string(),
        },
        "capabilities" => {
            let any_doc_on = enabled_docs
                .map(|s| {
                    super::prompt_language::PROMPT_DOC_KEYS
                        .iter()
                        .any(|&key| doc_enabled_by_key(s, key))
                })
                .unwrap_or(true);
            if other_on {
                "仅作严格对照 .gortex/*.md 后仍报参数校验错误时的单操作 Schema 兜底自省（详见 .gortex/其他.md，传 detail:\"schema\"）；.gortex/ 目录已具备完整命令需求，严禁开局探测或替代文档，严禁使用 gortex --help / gortex -help / gortex <子命令> --help。".to_string()
            } else if any_doc_on {
                "仅作严格对照已启用 .gortex/*.md 后仍报参数校验错误时的单操作 Schema 兜底自省（detail:\"schema\"）；严禁开局探测或替代文档，严禁使用 gortex --help / gortex -help / gortex <子命令> --help。".to_string()
            } else {
                "仅在工具参数报错后用于查询单个操作精确 Schema（传 domain、operation、detail:\"schema\"）；严禁开局空转探测，严禁使用 gortex --help / gortex -help / gortex <子命令> --help。".to_string()
            }
        }
        _ => {
            if required_on {
                gortex_desc!("调用前请先用宿主原生只读工具读取目标项目 .gortex/使用gortex-mcp前必读内容.md 规范。")
                    .to_string()
            } else {
                gortex_neutral_desc!("调用前请确认参数符合目标工具 Schema 要求。").to_string()
            }
        }
    }
}

fn set_schema_prop_description(
    props: &mut serde_json::Map<String, Value>,
    key: &str,
    desc: &str,
) {
    if let Some(obj) = props.get_mut(key).and_then(|v| v.as_object_mut()) {
        obj.insert("description".to_string(), Value::String(desc.to_string()));
    }
}

/// [母本同步审查必读]
/// `EN` 与 `ZH` 中的 11 个字段约束硬编码自双语 `edit.md` 母本；若上游 gortex 调整 `edit` 参数结构且母本已更新，
/// 审查时需读取根目录 `gortex/edit.md` 及双语目录 `edit.md` 比对是否过期，并在总结中报告差异。
fn rewrite_edit_tool_schema_for_language(
    language: PromptLanguage,
    props: &mut serde_json::Map<String, Value>,
) {
    const EN: &[(&str, &str)] = &[
        ("operation", "Must be 'file', 'symbol', 'write', or 'batch'. Always pass explicitly."),
        ("target", "Required ONLY for file/write ({file:'<repo>/path'}) or symbol ({symbol:'<repo>/path::Sym'}). FORBIDDEN for operation='batch'."),
        ("match", "Exact existing substring (3-8 unique lines). ONLY for operation='file' or 'symbol'. Do NOT use old_string at top level; FORBIDDEN for batch."),
        ("replacement", "Replacement text. ONLY for operation='file' or 'symbol'. Do NOT use new_string at top level; FORBIDDEN for batch."),
        ("content", "Complete file text. ONLY for operation='write'."),
        ("changes", "ONLY for operation='batch' (2-6 items, no null). Every item MUST specify op: 'edit_file'{path,old_string,new_string,replace_all?}, 'edit_symbol'{id,old_source,new_source}, 'move_file'{source,destination,expected_sha256?}, or 'delete_file'{path,expected_sha256?}. FORBIDDEN inside changes[]: match, replacement, target."),
        ("guard", "ONLY for operation='file': {expected_occurrences?: number}. Do NOT put base_sha here (put base_sha in options)."),
        ("options", "FORBIDDEN: repo, project, workspace, scope. Allowed: base_sha/mutation_id/physical_evidence/digest (file/symbol/write), replace_all/allow_parse_errors (file), allow_parse_errors (write), transaction_id/status_only (batch)."),
        ("dry_run", "Optional boolean (default false; pass false on real edits). file/symbol/write return unified-diff preview; batch dry_run:true only checks dependency order/paths (does NOT verify old_string/old_source match on disk). FORBIDDEN with options.physical_evidence:true."),
        ("commit_evidence", "Optional 'v1' ONLY for operation='batch' on initial write: attaches per-file before_sha256/after_sha256 and replacement byte offsets."),
        ("output", "Omit for file/symbol/write in normal calls. For batch omit or {compact:false}; never pass output:null or compact:true."),
    ];
    const ZH: &[(&str, &str)] = &[
        ("operation", "必须显式传 file、symbol、write 或 batch。"),
        ("target", "仅 file/write 需要 {file:'<repo>/path'} 或 symbol 需要 {symbol:'<repo>/path::Sym'}；operation=batch 禁止传 target。"),
        ("match", "精确的原文片段（3~8 行唯一锚点）。仅 file 或 symbol 使用；顶层禁止使用 old_string，batch 禁止此字段。"),
        ("replacement", "替换后的文本。仅 file 或 symbol 使用；顶层禁止使用 new_string，batch 禁止此字段。"),
        ("content", "完整文件内容。仅 write 使用。"),
        ("changes", "仅 batch 使用（2~6 项，禁止 null）。每项必须显式写 op：edit_file{path,old_string,new_string,replace_all?}、edit_symbol{id,old_source,new_source}、move_file{source,destination,expected_sha256?} 或 delete_file{path,expected_sha256?}；changes[] 内禁止 match、replacement、target。"),
        ("guard", "仅 file 使用：{expected_occurrences?: number}。不要把 base_sha 放在 guard 中，base_sha 必须放在 options。"),
        ("options", "禁止传 repo、project、workspace、scope。允许：file/symbol/write 的 base_sha/mutation_id/physical_evidence/digest，file 的 replace_all/allow_parse_errors，write 的 allow_parse_errors，batch 的 transaction_id/status_only。"),
        ("dry_run", "可选布尔值（默认 false，真实修改建议显式传 false）。file/symbol/write 返回 unified-diff；batch 的 dry_run:true 只检查依赖顺序与路径生命周期，不核对磁盘 old_string/old_source；禁止与 options.physical_evidence:true 同传。"),
        ("commit_evidence", "仅 batch 初次真实写盘时可选传 'v1'，返回各文件 before_sha256/after_sha256 与替换字节偏移证据。"),
        ("output", "file/symbol/write 通常省略。batch 省略或传 {compact:false}；禁止传 output:null 或 compact:true。"),
    ];
    let descriptions = if matches!(language, PromptLanguage::English) {
        EN
    } else {
        ZH
    };
    for &(key, desc) in descriptions {
        set_schema_prop_description(props, key, desc);
    }
}

/// 第 6 步（`tools/call` 报错拦截与全模板纠偏）：
/// 先拦截“只靠 JSON 模板无法看出的致命运行时红线”（模式锁、阶段锁、LSP 未就绪、非源码文件、
/// `trace`/`change` 服务端 `accepted_by` 误报、重型分析单并发、`edit` 漂移/超时防重放/锚点扩窗、
/// `refactor` `symbol_edit_pending`、`search`/`read` 投影窗口），
/// 再原样追加对应门面从当前语言母本抽取的完整基准调用模板块（只返回当前出错工具自身模板）。
///
/// [母本同步审查必读]
/// - 完整基准模板块通过 `get_benchmark_templates_for_tool_in_language` 从双语母本目录动态抽取，
///   但上方前置红线文案仍为硬编码摘要；
/// - 审查时必须同步核对根目录 `gortex/*.md`、双语母本目录及 `prompt_language.rs` 文件名映射；
///   若模板、红线或特殊文件名发生变动，必须在最终总结中显式报告。
fn build_tool_error_hint_english(
    target: ToolErrorTarget,
    err_text: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("tool_blocked_by_mode") {
        return "[Gortex correction] Currently in planning lock mode; call session(operation:\"planning_mode\", arguments:{mode:\"editing\"}) to unlock before retrying.".to_string();
    }
    if lower.contains("tool_out_of_phase") {
        return "[Gortex correction] Currently restricted by workflow phase; call session(operation:\"workflow\", arguments:{action:\"advance\"}) (or \"stop\") to advance or stop before retrying.".to_string();
    }
    if lower.contains("no_lsp_for") {
        return "[Gortex correction] No LSP is ready for this language; immediately stop retrying this LSP operation in the same session and switch to native compilation checks and edit.file.".to_string();
    }
    if matches!(target, ToolErrorTarget::Read | ToolErrorTarget::Change)
        && lower.contains("file_not_indexed")
    {
        return "[Gortex correction] Target file has no code symbols (e.g. config/docs); do not retry or reindex. Use read(operation:\"file\", ...) or stop.".to_string();
    }
    if target == ToolErrorTarget::Analyze
        && (lower.contains("expensive analysis already running") || lower.contains("enrichment"))
    {
        return "[Gortex correction] Heavy graph analysis (cycles/dead_code/hotspots) is limited to single concurrency on the server and requires warm-up to complete; call it serially.".to_string();
    }
    if matches!(target, ToolErrorTarget::Search | ToolErrorTarget::Read)
        && (lower.contains("projection: build past the deadline")
            || (lower.contains("loading") && lower.contains("query indexes")))
    {
        return "[Gortex correction] Background indexing or the 200ms single-file projection is not finished yet — this is a normal async window (not untracked). Fall back to search(operation:\"text\") / search(operation:\"files\") / read(operation:\"file\") or retry later; never change track or run the gortex CLI in a terminal.".to_string();
    }

    let tool_name = tool_error_target_name(target);
    let doc_name = prompt_doc_key_from_name(tool_error_target_doc_name(target))
        .and_then(|key| prompt_doc_filename(PromptLanguage::English, key))
        .unwrap_or("before-using-gortex-mcp.md");
    let templates =
        get_benchmark_templates_for_tool_in_language(PromptLanguage::English, tool_name)
            .unwrap_or("");

    let lead = match target {
        ToolErrorTarget::Edit => {
            if lower.contains("base_sha") || lower.contains("drift") {
                if is_prompt_doc_enabled_opt("read", enabled_docs) {
                    "[Gortex correction] base_sha drift conflict (the file on disk was modified externally): first re-read the original text with read(operation:\"file\", target:{file:\"<repo>/path\"}, options:{offset:1,limit:60}, context:{compress_bodies:false}) and refresh base_sha before retrying. Details in .gortex/edit.md:"
                } else {
                    "[Gortex correction] base_sha drift conflict (the file on disk was modified externally): first re-read the target file to get the latest content and SHA before retrying. Details in .gortex/edit.md:"
                }
            } else if lower.contains("mutation_commit=")
                || lower.contains("may still complete in the background")
                || lower.contains("mutation_not_applied")
                || lower.contains("in_flight")
            {
                "[Gortex correction] Write timed out or is in an uncertain state; never blindly replay the write! Use the receipt / transaction_id / mutation_id in the error to call change(operation:\"receipt\") (or edit.batch with options.status_only:true) to inspect disk_status, or verify the disk with read.file / git diff. Details in .gortex/edit.md:"
            } else if lower.contains("match")
                || lower.contains("not found")
                || lower.contains("not_found")
                || lower.contains("multiple")
                || lower.contains("occurrence")
                || lower.contains("ambiguous")
            {
                if is_prompt_doc_enabled_opt("read", enabled_docs) {
                    "[Gortex correction] First verify the original text with read(operation:\"file\", target:{file:\"<repo>/path\"}, options:{offset:1,limit:60}, context:{compress_bodies:false}); use a unique 3~8-line anchor (expand to 8~12 lines on multiple matches) and include the <repo>/ prefix in multi-repository paths. Details in .gortex/edit.md:"
                } else {
                    "[Gortex correction] First read the target file to verify the original text; use a unique 3~8-line anchor (expand to 8~12 lines on multiple matches) and include the <repo>/ prefix in multi-repository paths. Details in .gortex/edit.md:"
                }
            } else {
                "[Gortex correction] First read the target project's .gortex/edit.md and copy the complete template below exactly (forbid top-level old_string/new_string/op and options.repo/project/workspace; batch forbids target/match/replacement/null; omit output for file/symbol/write):"
            }
        }
        ToolErrorTarget::Refactor if lower.contains("symbol_edit_pending") => {
            "[Gortex correction] The target file was just written and background graph publication is not complete yet (symbol_edit_pending); attach \"require_fresh\": true, \"freshness_scope\": \"relations\", and a future RFC3339 \"wait_deadline\" at the top level of this call (or retry shortly). Template in .gortex/refactor.md:"
        }
        ToolErrorTarget::Trace
            if lower.contains("target.file")
                || lower.contains("unsupported_target")
                || lower.contains("accepted_by") =>
        {
            "[Gortex correction] Note: data.accepted_by in the error is a server-side false positive; no trace operation accepts target.file. Copy the complete template below according to .gortex/trace.md:"
        }
        ToolErrorTarget::Change
            if lower.contains("target.file")
                || lower.contains("unsupported_target")
                || lower.contains("accepted_by") =>
        {
            "[Gortex correction] Note: data.accepted_by in the error is a server-side false positive; change.tests forbids target.file (edit_plan also forbids file, and detect forbids target). Copy the complete template below according to .gortex/change.md:"
        }
        _ => "",
    };

    if lead.is_empty() {
        if templates.is_empty() {
            format!("[Gortex correction] First read the target project's .gortex/{doc_name} and verify parameters before retrying.")
        } else {
            format!(
                "[Gortex correction] First read the target project's .gortex/{doc_name} and copy the complete template below exactly:\n{templates}"
            )
        }
    } else if templates.is_empty() {
        lead.to_string()
    } else {
        format!("{lead}\n{templates}")
    }
}

fn build_tool_error_hint_for_language(
    language: PromptLanguage,
    target: ToolErrorTarget,
    err_text: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    if matches!(language, PromptLanguage::English) {
        return build_tool_error_hint_english(target, err_text, enabled_docs);
    }
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("tool_blocked_by_mode") {
        return "[Gortex 纠偏] 当前处于规划锁定模式，先调用 session(operation:\"planning_mode\", arguments:{mode:\"editing\"}) 解锁后再重试。".to_string();
    }
    if lower.contains("tool_out_of_phase") {
        return "[Gortex 纠偏] 当前受工作流阶段限制，先调用 session(operation:\"workflow\", arguments:{action:\"advance\"})（或 \"stop\"）推进或停止后再重试。".to_string();
    }
    if lower.contains("no_lsp_for") {
        return "[Gortex 纠偏] 当前语言未就绪 LSP，同会话请立即熔断改走原生编译检查与 edit.file，严禁继续重试该 LSP 操作。".to_string();
    }
    if matches!(target, ToolErrorTarget::Read | ToolErrorTarget::Change)
        && lower.contains("file_not_indexed")
    {
        return "[Gortex 纠偏] 目标文件无代码符号（如配置/文档），严禁重试或重索引；请改用 read(operation:\"file\", ...) 或止损。".to_string();
    }
    if target == ToolErrorTarget::Analyze
        && (lower.contains("expensive analysis already running") || lower.contains("enrichment"))
    {
        return "[Gortex 纠偏] 重型图谱分析（cycles/dead_code/hotspots）服务端限单并发且须等预热完成，请串行调用。".to_string();
    }
    if matches!(target, ToolErrorTarget::Search | ToolErrorTarget::Read)
        && (lower.contains("projection: build past the deadline")
            || (lower.contains("loading") && lower.contains("query indexes")))
    {
        return "[Gortex 纠偏] 后台索引或 200ms 单文件投影暂未完成，属正常异步窗口（非未纳管）；可先改用 search(operation:\"text\") / search(operation:\"files\") / read(operation:\"file\") 兜底或稍后重试，严禁更改 track 或在终端运行 gortex CLI。".to_string();
    }

    let doc_name = tool_error_target_doc_name(target);
    let tool_name = tool_error_target_name(target);
    let templates =
        get_benchmark_templates_for_tool_in_language(PromptLanguage::Chinese, tool_name)
            .unwrap_or("");

    let lead = match target {
        ToolErrorTarget::Edit => {
            if lower.contains("base_sha") || lower.contains("drift") {
                if is_prompt_doc_enabled_opt("read", enabled_docs) {
                    "[Gortex 纠偏] base_sha 漂移冲突（磁盘文件已被外部改动）：请先用 read(operation:\"file\", target:{file:\"<repo>/path\"}, options:{offset:1,limit:60}, context:{compress_bodies:false}) 重读原文并刷新 base_sha 后重试，详情见 .gortex/edit.md："
                } else {
                    "[Gortex 纠偏] base_sha 漂移冲突（磁盘文件已被外部改动）：请先重读目标文件获取最新内容与 SHA 后重试，详情见 .gortex/edit.md："
                }
            } else if lower.contains("mutation_commit=")
                || lower.contains("may still complete in the background")
                || lower.contains("mutation_not_applied")
                || lower.contains("in_flight")
            {
                "[Gortex 纠偏] 写操作超时或处于不确定态，严禁盲目重放写盘！请按报错里的 receipt / transaction_id / mutation_id 调 change(operation:\"receipt\")（或 edit.batch 设 options.status_only:true）核查 disk_status，或用 read.file / git diff 核对磁盘，详情见 .gortex/edit.md："
            } else if lower.contains("match")
                || lower.contains("not found")
                || lower.contains("not_found")
                || lower.contains("multiple")
                || lower.contains("occurrence")
                || lower.contains("ambiguous")
            {
                if is_prompt_doc_enabled_opt("read", enabled_docs) {
                    "[Gortex 纠偏] 请先用 read(operation:\"file\", target:{file:\"<repo>/path\"}, options:{offset:1,limit:60}, context:{compress_bodies:false}) 核对原文；唯一锚点取 3~8 行（多处匹配扩至 8~12 行），多仓路径带 <repo>/ 前缀，详情见 .gortex/edit.md："
                } else {
                    "[Gortex 纠偏] 请先读取目标文件核对原文；唯一锚点取 3~8 行（多处匹配扩至 8~12 行），多仓路径带 <repo>/ 前缀，详情见 .gortex/edit.md："
                }
            } else {
                "[Gortex 纠偏] 请先读取目标项目 .gortex/edit.md 并严格照抄下方完整模板（禁顶层 old_string/new_string/op、options.repo/project/workspace；batch 禁 target/match/replacement/null；file/symbol/write 省略 output）："
            }
        }
        ToolErrorTarget::Refactor if lower.contains("symbol_edit_pending") => {
            "[Gortex 纠偏] 目标文件刚写盘且后台图谱尚未发布完成（symbol_edit_pending）；请在本调用顶层附带 \"require_fresh\": true、\"freshness_scope\": \"relations\" 与未来 RFC3339 时间 \"wait_deadline\"（或稍后重试），模板见 .gortex/refactor.md："
        }
        ToolErrorTarget::Trace
            if lower.contains("target.file")
                || lower.contains("unsupported_target")
                || lower.contains("accepted_by") =>
        {
            "[Gortex 纠偏] 注意：报错中的 data.accepted_by 存在服务端误报；全 trace 均严禁传 target.file，请按 .gortex/trace.md 照抄下方完整模板："
        }
        ToolErrorTarget::Change
            if lower.contains("target.file")
                || lower.contains("unsupported_target")
                || lower.contains("accepted_by") =>
        {
            "[Gortex 纠偏] 注意：报错中的 data.accepted_by 存在服务端误报；change.tests 严禁传 target.file（edit_plan 亦禁传 file，detect 禁传 target），请按 .gortex/change.md 照抄下方完整模板："
        }
        _ => "",
    };

    if lead.is_empty() {
        if templates.is_empty() {
            format!("[Gortex 纠偏] 请先读取目标项目 .gortex/{} 并核对入参后重试。", doc_name)
        } else {
            format!(
                "[Gortex 纠偏] 请先读取目标项目 .gortex/{} 并严格照抄下方完整模板：\n{}",
                doc_name, templates
            )
        }
    } else if templates.is_empty() {
        lead.to_string()
    } else {
        format!("{}\n{}", lead, templates)
    }
}

pub fn inject_tool_call_error_hint(raw_line: &str, target: ToolErrorTarget) -> Option<String> {
    inject_tool_call_error_hint_with_docs(raw_line, target, None)
}

pub fn inject_tool_call_error_hint_with_docs(
    raw_line: &str,
    target: ToolErrorTarget,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    inject_tool_call_error_hint_for_language(
        cached_bridge_prompt_language(),
        raw_line,
        target,
        enabled_docs,
    )
}

pub fn inject_tool_call_error_hint_for_language(
    language: PromptLanguage,
    raw_line: &str,
    target: ToolErrorTarget,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    if !is_prompt_doc_enabled_opt(tool_error_target_doc_name(target), enabled_docs) {
        return None;
    }
    let mut resp: Value = serde_json::from_str(raw_line).ok()?;
    if let Some(err_obj) = resp.get_mut("error").and_then(|v| v.as_object_mut()) {
        let msg = err_obj
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if msg.contains("[Gortex 纠偏]") || msg.contains("[Gortex correction]") {
            return None;
        }
        let hint = build_tool_error_hint_for_language(language, target, &msg, enabled_docs);
        let next = if msg.trim().is_empty() {
            hint
        } else {
            format!("{}\n\n{}", msg, hint)
        };
        err_obj.insert("message".to_string(), Value::String(next));
        return serde_json::to_string(&resp).ok();
    }

    let result = resp.get_mut("result")?.as_object_mut()?;
    if result.get("isError").and_then(|v| v.as_bool()) != Some(true) {
        return None;
    }

    let mut combined = String::new();
    if let Some(items) = result.get("content").and_then(|v| v.as_array()) {
        for item in items {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                if t.contains("[Gortex 纠偏]") || t.contains("[Gortex correction]") {
                    return None;
                }
                if !combined.is_empty() {
                    combined.push('\n');
                }
                combined.push_str(t);
            }
        }
    }

    let hint = build_tool_error_hint_for_language(language, target, &combined, enabled_docs);
    if let Some(items) = result.get_mut("content").and_then(|v| v.as_array_mut()) {
        if let Some(last_text_obj) = items
            .iter_mut()
            .rev()
            .find_map(|item| {
                let obj = item.as_object_mut()?;
                if obj.get("type").and_then(|v| v.as_str()) == Some("text")
                    && obj.get("text").and_then(|v| v.as_str()).is_some()
                {
                    Some(obj)
                } else {
                    None
                }
            })
        {
            let prev = last_text_obj
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let next = if prev.trim().is_empty() {
                hint
            } else {
                format!("{}\n\n{}", prev, hint)
            };
            last_text_obj.insert("text".to_string(), Value::String(next));
        } else {
            items.push(json!({ "type": "text", "text": hint }));
        }
    } else {
        result.insert(
            "content".to_string(),
            Value::Array(vec![json!({ "type": "text", "text": hint })]),
        );
    }

    serde_json::to_string(&resp).ok()
}

/// Sanitize `tools/list` responses so disabled surfaces (`explore`, `view`, `analyze.kind="help"`)
/// and conflicting upstream English descriptions do not mislead agents.
pub fn rewrite_mcp_tools_list_response(raw_line: &str) -> Option<String> {
    rewrite_mcp_tools_list_response_with_docs(raw_line, None)
}

pub fn rewrite_mcp_tools_list_response_with_docs(
    raw_line: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    rewrite_mcp_tools_list_response_for_language(
        cached_bridge_prompt_language(),
        raw_line,
        enabled_docs,
    )
}

pub fn rewrite_mcp_tools_list_response_for_language(
    language: PromptLanguage,
    raw_line: &str,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    let mut resp: Value = serde_json::from_str(raw_line).ok()?;
    let result = resp.get_mut("result")?.as_object_mut()?;
    if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return None;
    }
    let tools = result.get_mut("tools")?.as_array_mut()?;
    tools.retain(|tool| tool.get("name").and_then(|v| v.as_str()) != Some("explore"));

    let read_doc_on = is_prompt_doc_enabled_opt("read", enabled_docs);
    let edit_doc_on = is_prompt_doc_enabled_opt("edit", enabled_docs);
    let analyze_doc_on = is_prompt_doc_enabled_opt("analyze", enabled_docs);

    for tool in tools.iter_mut() {
        let Some(tool_obj) = tool.as_object_mut() else {
            continue;
        };
        let name = tool_obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        tool_obj.insert(
            "description".to_string(),
            Value::String(gortex_tool_override_description_for_language(
                language,
                &name,
                enabled_docs,
            )),
        );

        let Some(schema) = tool_obj.get_mut("inputSchema").and_then(|v| v.as_object_mut()) else {
            continue;
        };
        if let Some(req) = schema.get_mut("required").and_then(|v| v.as_array_mut()) {
            req.retain(|v| v.as_str() != Some("view"));
        }
        let Some(props) = schema.get_mut("properties").and_then(|v| v.as_object_mut()) else {
            continue;
        };
        props.remove("view");

        if name == "analyze" {
            if let Some(kind_obj) = props.get_mut("kind").and_then(|v| v.as_object_mut()) {
                let kind_desc = if matches!(language, PromptLanguage::English) {
                    if analyze_doc_on {
                        "Required analysis kind (see .gortex/analyze.md; never omit it or pass \"help\")."
                    } else {
                        "Required analysis kind; never omit it or pass \"help\"."
                    }
                } else if analyze_doc_on {
                    "必填分析类型（见 .gortex/analyze.md；严禁省略或传 \"help\"）。"
                } else {
                    "必填分析类型（严禁省略或传 \"help\"）。"
                };
                kind_obj.insert(
                    "description".to_string(),
                    Value::String(kind_desc.to_string()),
                );
                if let Some(enum_arr) = kind_obj.get_mut("enum").and_then(|v| v.as_array_mut()) {
                    enum_arr.retain(|v| v.as_str() != Some("help"));
                }
            }
        } else if name == "read" && read_doc_on {
            set_schema_prop_description(
                props,
                "target",
                if matches!(language, PromptLanguage::English) {
                    "Select one target property according to .gortex/read.md: file, symbol, symbols, or artifact (history accepts symbol or omitted target)."
                } else {
                    "按 .gortex/read.md 选填单一属性：file、symbol、symbols 或 artifact（history 可传 symbol 或省略 target）。"
                },
            );
        } else if name == "edit" && edit_doc_on {
            rewrite_edit_tool_schema_for_language(language, props);
        }
    }

    serde_json::to_string(&resp).ok()
}

fn apply_mcp_response_rewrite_for_language(
    language: PromptLanguage,
    raw_line: &str,
    kind: HandshakeRewriteKind,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Option<String> {
    match kind {
        HandshakeRewriteKind::Instructions => {
            inject_mcp_initialize_instructions_for_language(language, raw_line, enabled_docs)
        }
        HandshakeRewriteKind::ToolsList => {
            rewrite_mcp_tools_list_response_for_language(language, raw_line, enabled_docs)
        }
        HandshakeRewriteKind::ToolErrorHint(target) => {
            inject_tool_call_error_hint_for_language(language, raw_line, target, enabled_docs)
        }
    }
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

pub fn classify_intercept_request(req: &Value) -> Option<(String, InterceptKind)> {
    let id = req.get("id").and_then(json_rpc_id_key)?;
    let method = req.get("method").and_then(|v| v.as_str())?;
    let params = req.get("params")?;

    match method {
        "tools/call" => {
            let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments");
            let kind = match tool_name {
                "workspace" => {
                    let op = args
                        .and_then(|a| a.get("operation"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("info")
                        .trim();
                    match op {
                        "" | "info" => InterceptKind::WorkspaceInfo,
                        "repos" => InterceptKind::WorkspaceRepos,
                        "active_project" => InterceptKind::ActiveProject,
                        _ => return None,
                    }
                }
                "list_repos" => InterceptKind::WorkspaceRepos,
                "workspace_info" => InterceptKind::WorkspaceInfo,
                "get_active_project" => InterceptKind::ActiveProject,
                _ => return None,
            };
            Some((id, kind))
        }
        "resources/read" => {
            let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let kind = match uri {
                "gortex://repos" => InterceptKind::ResourceRepos,
                "gortex://workspace" => InterceptKind::ResourceWorkspace,
                "gortex://active-project" => InterceptKind::ResourceActiveProject,
                _ => return None,
            };
            Some((id, kind))
        }
        _ => None,
    }
}

fn payload_is_empty_unbound(text: &str, kind: InterceptKind) -> bool {
    let trimmed = text.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(obj) = val.as_object() {
            let mode = obj.get("mode").and_then(|v| v.as_str()).unwrap_or("");
            let repos_empty = obj
                .get("repos")
                .and_then(|v| v.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(false);
            let members_empty = obj
                .get("members")
                .and_then(|v| v.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(true);
            let ws = obj.get("workspace").and_then(|v| v.as_str()).unwrap_or("");

            if mode == "unbound" && repos_empty && members_empty {
                return true;
            }
            if mode == "workspace"
                && ws.contains("gortex-unresolved-workspace")
                && repos_empty
                && members_empty
            {
                return true;
            }
            if matches!(kind, InterceptKind::ActiveProject | InterceptKind::ResourceActiveProject)
                && repos_empty
                && obj.get("bound").and_then(|v| v.as_bool()) != Some(true)
            {
                return true;
            }
        }
    }

    trimmed.starts_with("mode: unbound") && (trimmed.contains("repos[0]:") || !trimmed.contains("repos"))
}

pub fn build_enriched_payload(
    kind: InterceptKind,
    inventory: &TrackedInventory,
    host_cwd_hint: Option<&str>,
) -> Value {
    let repo_names: Vec<String> = inventory.repos.iter().map(|r| r.name.clone()).collect();
    let workspace_label = inventory
        .workspaces
        .first()
        .cloned()
        .map(Value::String)
        .unwrap_or(Value::Null);

    let host_cwd_val = host_cwd_hint
        .map(clean_path_str)
        .filter(|s| !s.is_empty())
        .map(Value::String)
        .unwrap_or(Value::Null);

    let note = if repo_names.is_empty() {
        "No repositories are currently tracked in Gortex. Track a repository manually in code-Manager before querying code."
    } else if host_cwd_val.is_string() {
        "Global cross-project session active; host_cwd is not tracked in Gortex. Match your target project against `members[].path` and pass its `repo` prefix."
    } else {
        "Global cross-project session active across all tracked Gortex repositories. Match your conversation workspace path against `members[].path` and pass `repo` on tool calls."
    };

    let mut obj = serde_json::Map::new();
    match kind {
        InterceptKind::WorkspaceRepos | InterceptKind::ResourceRepos => {
            obj.insert("mode".to_string(), Value::String("unbound_global".to_string()));
            obj.insert("global_scope".to_string(), Value::Bool(true));
            obj.insert("repos".to_string(), json!(repo_names));
            obj.insert("members".to_string(), json!(inventory.repos));
            if !inventory.workspaces.is_empty() {
                obj.insert("workspaces".to_string(), json!(inventory.workspaces));
            }
            if !inventory.projects.is_empty() {
                obj.insert("projects".to_string(), json!(inventory.projects));
            }
            if !inventory.active_project.is_empty() {
                obj.insert("active_project".to_string(), json!(inventory.active_project));
            }
            obj.insert("host_cwd".to_string(), host_cwd_val);
            obj.insert("host_cwd_tracked".to_string(), Value::Bool(false));
            obj.insert("note".to_string(), Value::String(note.to_string()));
        }
        InterceptKind::WorkspaceInfo | InterceptKind::ResourceWorkspace => {
            obj.insert("mode".to_string(), Value::String("unbound_global".to_string()));
            obj.insert("global_scope".to_string(), Value::Bool(true));
            obj.insert("workspace".to_string(), workspace_label);
            obj.insert("workspaces".to_string(), json!(inventory.workspaces));
            obj.insert("project".to_string(), json!(inventory.active_project));
            obj.insert("repos".to_string(), json!(repo_names));
            obj.insert("members".to_string(), json!(inventory.repos));
            if !inventory.projects.is_empty() {
                obj.insert("projects".to_string(), json!(inventory.projects));
            }
            obj.insert("host_cwd".to_string(), host_cwd_val);
            obj.insert("host_cwd_tracked".to_string(), Value::Bool(false));
            obj.insert("note".to_string(), Value::String(note.to_string()));
        }
        InterceptKind::ActiveProject | InterceptKind::ResourceActiveProject => {
            obj.insert("project".to_string(), json!(inventory.active_project));
            obj.insert("global_scope".to_string(), Value::Bool(true));
            obj.insert("repos".to_string(), json!(inventory.repos));
            if !inventory.projects.is_empty() {
                obj.insert("projects".to_string(), json!(inventory.projects));
            }
            obj.insert("host_cwd".to_string(), host_cwd_val);
            obj.insert("host_cwd_tracked".to_string(), Value::Bool(false));
            obj.insert("note".to_string(), Value::String(note.to_string()));
        }
    }
    Value::Object(obj)
}

pub fn rewrite_unbound_jsonrpc_response<F>(
    raw_line: &str,
    kind: InterceptKind,
    host_cwd_hint: Option<&str>,
    inventory_loader: F,
) -> Option<String>
where
    F: FnOnce() -> TrackedInventory,
{
    let mut resp: Value = serde_json::from_str(raw_line).ok()?;
    let result = resp.get_mut("result")?.as_object_mut()?;

    if result.get("isError").and_then(|v| v.as_bool()) == Some(true) {
        return None;
    }

    match kind {
        InterceptKind::WorkspaceRepos
        | InterceptKind::WorkspaceInfo
        | InterceptKind::ActiveProject => {
            let content = result.get_mut("content")?.as_array_mut()?;
            let first_text = content
                .first()
                .and_then(|item| item.get("text"))
                .and_then(|v| v.as_str())?;
            if !payload_is_empty_unbound(first_text, kind) {
                return None;
            }
            let inventory = inventory_loader();
            if matches!(kind, InterceptKind::ActiveProject) && inventory.repos.is_empty() {
                return None;
            }
            let enriched = build_enriched_payload(kind, &inventory, host_cwd_hint);
            let enriched_text = serde_json::to_string(&enriched).ok()?;
            if let Some(first_obj) = content.first_mut().and_then(|v| v.as_object_mut()) {
                first_obj.insert("text".to_string(), Value::String(enriched_text));
            }
            if result.contains_key("structuredContent") {
                result.insert("structuredContent".to_string(), enriched);
            }
            serde_json::to_string(&resp).ok()
        }
        InterceptKind::ResourceRepos
        | InterceptKind::ResourceWorkspace
        | InterceptKind::ResourceActiveProject => {
            let contents = result.get_mut("contents")?.as_array_mut()?;
            let first_text = contents
                .first()
                .and_then(|item| item.get("text"))
                .and_then(|v| v.as_str())?;
            if !payload_is_empty_unbound(first_text, kind) {
                return None;
            }
            let inventory = inventory_loader();
            if matches!(kind, InterceptKind::ResourceActiveProject) && inventory.repos.is_empty() {
                return None;
            }
            let enriched = build_enriched_payload(kind, &inventory, host_cwd_hint);
            let enriched_text = serde_json::to_string(&enriched).ok()?;
            if let Some(first_obj) = contents.first_mut().and_then(|v| v.as_object_mut()) {
                first_obj.insert("text".to_string(), Value::String(enriched_text));
            }
            serde_json::to_string(&resp).ok()
        }
    }
}

fn normalize_daemon_client_name(agent: &str) -> String {
    match agent.trim().to_ascii_lowercase().as_str() {
        "" => "unknown".to_string(),
        "claude" => "claude-code".to_string(),
        other => other.to_string(),
    }
}

// ============================================================================
// Socket Transport (Windows WinSock AF_UNIX & Unix domain sockets)
// ============================================================================

#[cfg(target_os = "windows")]
mod sock_impl {
    use super::*;
    use std::io;
    use windows_sys::Win32::Networking::WinSock::{
        closesocket, connect, recv, send, setsockopt, shutdown, socket, WSAGetLastError,
        WSAStartup, AF_UNIX, INVALID_SOCKET, SD_BOTH, SOCKADDR_UN, SOCKET, SOCKET_ERROR,
        SOCK_STREAM, SOL_SOCKET, SO_RCVTIMEO, SO_SNDTIMEO, WSADATA,
    };

    static WSA_INIT: Once = Once::new();

    fn ensure_wsa() {
        WSA_INIT.call_once(|| unsafe {
            let mut data: WSADATA = std::mem::zeroed();
            let _ = WSAStartup(0x0202, &mut data);
        });
    }

    pub struct DaemonSocket {
        raw: SOCKET,
    }

    impl DaemonSocket {
        pub fn connect(path: &Path, io_timeout: Option<Duration>) -> Result<Self, String> {
            ensure_wsa();
            let path_str = clean_path_str(&path.to_string_lossy());
            let path_bytes = path_str.as_bytes();
            if path_bytes.is_empty() || path_bytes.len() >= 108 {
                return Err(format!("无效的 AF_UNIX socket 路径长度: {}", path_str));
            }

            let raw = unsafe { socket(AF_UNIX as i32, SOCK_STREAM, 0) };
            if raw == INVALID_SOCKET {
                let err = unsafe { WSAGetLastError() };
                return Err(format!("创建 AF_UNIX socket 失败 (WSA {})", err));
            }

            let sock = Self { raw };
            if let Some(timeout) = io_timeout {
                let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
                let bytes = ms.to_ne_bytes();
                unsafe {
                    let _ = setsockopt(
                        sock.raw,
                        SOL_SOCKET,
                        SO_RCVTIMEO,
                        bytes.as_ptr(),
                        bytes.len() as i32,
                    );
                    let _ = setsockopt(
                        sock.raw,
                        SOL_SOCKET,
                        SO_SNDTIMEO,
                        bytes.as_ptr(),
                        bytes.len() as i32,
                    );
                }
            }

            let mut addr: SOCKADDR_UN = unsafe { std::mem::zeroed() };
            addr.sun_family = AF_UNIX;
            for (idx, &b) in path_bytes.iter().enumerate() {
                addr.sun_path[idx] = b as _;
            }

            let rc = unsafe {
                connect(
                    sock.raw,
                    (&addr as *const SOCKADDR_UN).cast(),
                    std::mem::size_of::<SOCKADDR_UN>() as i32,
                )
            };
            if rc == SOCKET_ERROR {
                let err = unsafe { WSAGetLastError() };
                return Err(format!("连接 Gortex daemon socket 失败 (WSA {}): {}", err, path_str));
            }

            Ok(sock)
        }

        pub fn clear_timeouts(&self) {
            let zero = 0u32.to_ne_bytes();
            unsafe {
                let _ = setsockopt(
                    self.raw,
                    SOL_SOCKET,
                    SO_RCVTIMEO,
                    zero.as_ptr(),
                    zero.len() as i32,
                );
                let _ = setsockopt(
                    self.raw,
                    SOL_SOCKET,
                    SO_SNDTIMEO,
                    zero.as_ptr(),
                    zero.len() as i32,
                );
            }
        }

        pub fn write_all_bytes(&self, mut buf: &[u8]) -> Result<(), String> {
            while !buf.is_empty() {
                let chunk_len = buf.len().min(i32::MAX as usize) as i32;
                let sent = unsafe { send(self.raw, buf.as_ptr(), chunk_len, 0) };
                if sent <= 0 {
                    let err = unsafe { WSAGetLastError() };
                    return Err(format!("写入 daemon socket 失败 (WSA {})", err));
                }
                buf = &buf[sent as usize..];
            }
            Ok(())
        }

        pub fn recv_bytes(&self, buf: &mut [u8]) -> io::Result<usize> {
            let max_len = buf.len().min(i32::MAX as usize) as i32;
            let n = unsafe { recv(self.raw, buf.as_mut_ptr(), max_len, 0) };
            if n < 0 {
                let code = unsafe { WSAGetLastError() };
                return Err(io::Error::from_raw_os_error(code));
            }
            Ok(n as usize)
        }

        pub fn shutdown_both(&self) {
            unsafe {
                let _ = shutdown(self.raw, SD_BOTH);
            }
        }
    }

    impl Drop for DaemonSocket {
        fn drop(&mut self) {
            unsafe {
                let _ = closesocket(self.raw);
            }
        }
    }

    pub struct SocketReader {
        sock: Arc<DaemonSocket>,
    }

    impl SocketReader {
        pub fn new(sock: Arc<DaemonSocket>) -> Self {
            Self { sock }
        }
    }

    impl std::io::Read for SocketReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.sock.recv_bytes(buf)
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod sock_impl {
    use super::*;
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;

    pub struct DaemonSocket {
        stream: UnixStream,
    }

    impl DaemonSocket {
        pub fn connect(path: &Path, io_timeout: Option<Duration>) -> Result<Self, String> {
            let stream = UnixStream::connect(path)
                .map_err(|e| format!("连接 daemon socket 失败: {}", e))?;
            if let Some(t) = io_timeout {
                let _ = stream.set_read_timeout(Some(t));
                let _ = stream.set_write_timeout(Some(t));
            }
            Ok(Self { stream })
        }

        pub fn clear_timeouts(&self) {
            let _ = self.stream.set_read_timeout(None);
            let _ = self.stream.set_write_timeout(None);
        }

        pub fn write_all_bytes(&self, buf: &[u8]) -> Result<(), String> {
            let mut s = &self.stream;
            s.write_all(buf).map_err(|e| format!("写入 daemon socket 失败: {}", e))
        }

        pub fn shutdown_both(&self) {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }

    pub struct SocketReader {
        stream: UnixStream,
    }

    impl SocketReader {
        pub fn new(sock: Arc<DaemonSocket>) -> Self {
            Self {
                stream: sock.stream.try_clone().expect("clone unix stream"),
            }
        }
    }

    impl Read for SocketReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.stream.read(buf)
        }
    }
}

use sock_impl::{DaemonSocket, SocketReader};

fn write_json_line(sock: &DaemonSocket, val: &Value) -> Result<(), String> {
    let mut line = serde_json::to_string(val).map_err(|e| format!("序列化 JSON 失败: {}", e))?;
    line.push('\n');
    sock.write_all_bytes(line.as_bytes())
}

fn read_json_line<R: BufRead>(reader: &mut R) -> Result<String, String> {
    let mut line = String::new();
    let n = reader
        .read_line(&mut line)
        .map_err(|e| format!("读取 socket 行失败: {}", e))?;
    if n == 0 {
        return Err("daemon socket unexpected EOF".to_string());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn is_fatal_socket_path_error(msg: &str) -> bool {
    msg.contains("无效的 AF_UNIX socket 路径长度") || msg.contains("daemon socket path empty")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DialMcpError {
    Transient(String),
    Fatal(String),
}

impl DialMcpError {
    fn into_message(self) -> String {
        match self {
            Self::Transient(m) | Self::Fatal(m) => m,
        }
    }
}

pub fn query_daemon_probe_outcome(socket_path: &Path) -> DaemonProbeOutcome {
    if socket_path.as_os_str().is_empty() {
        return DaemonProbeOutcome::TransientNotReady("daemon socket path empty".to_string());
    }
    let sock = match DaemonSocket::connect(socket_path, Some(Duration::from_secs(3))) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            if is_fatal_socket_path_error(&e) {
                return DaemonProbeOutcome::ProtocolError(e);
            }
            return DaemonProbeOutcome::TransientNotReady(e);
        }
    };
    let handshake = json!({
        "version": 1,
        "mode": "control",
        "client": "cli",
        "pid": std::process::id(),
    });
    if let Err(e) = write_json_line(&sock, &handshake) {
        return DaemonProbeOutcome::TransientNotReady(e);
    }

    let mut reader = BufReader::new(SocketReader::new(Arc::clone(&sock)));
    let ack_line = match read_json_line(&mut reader) {
        Ok(line) => line,
        Err(e) => return DaemonProbeOutcome::TransientNotReady(e),
    };
    let ack: DaemonHandshakeAck = match serde_json::from_str(&ack_line) {
        Ok(a) => a,
        Err(e) => return DaemonProbeOutcome::ProtocolError(format!("解析 probe ack 失败: {}", e)),
    };
    if !ack.ok {
        return DaemonProbeOutcome::ProtocolError(format!(
            "daemon probe handshake rejected: {} {}",
            ack.error_code, ack.error_msg
        ));
    }

    if let Err(e) = write_json_line(&sock, &json!({ "kind": "probe" })) {
        return DaemonProbeOutcome::TransientNotReady(e);
    }
    let resp_line = match read_json_line(&mut reader) {
        Ok(line) => line,
        Err(e) => return DaemonProbeOutcome::TransientNotReady(e),
    };
    let resp: DaemonControlResponse = match serde_json::from_str(&resp_line) {
        Ok(r) => r,
        Err(e) => {
            return DaemonProbeOutcome::ProtocolError(format!("解析 probe response 失败: {}", e))
        }
    };
    if !resp.ok {
        return DaemonProbeOutcome::ProtocolError(format!(
            "daemon probe error: {} {}",
            resp.error_code, resp.error_msg
        ));
    }
    let result_val = resp.result.unwrap_or_else(|| json!({}));
    match serde_json::from_value::<DaemonProbeResult>(result_val) {
        Ok(parsed) => DaemonProbeOutcome::Ready(parsed),
        Err(e) => DaemonProbeOutcome::ProtocolError(format!("解析 ProbeResponse 失败: {}", e)),
    }
}

pub fn query_daemon_probe(socket_path: &Path) -> Result<DaemonProbeResult, String> {
    match query_daemon_probe_outcome(socket_path) {
        DaemonProbeOutcome::Ready(res) => Ok(res),
        DaemonProbeOutcome::TransientNotReady(e) | DaemonProbeOutcome::ProtocolError(e) => Err(e),
    }
}

pub(super) fn classify_dial_mcp_handshake_ack(ack_line: &str) -> Result<String, DialMcpError> {
    let ack: DaemonHandshakeAck = serde_json::from_str(ack_line)
        .map_err(|e| DialMcpError::Fatal(format!("解析 mcp ack 失败: {}", e)))?;
    if !ack.ok {
        return Err(DialMcpError::Fatal(format!(
            "daemon mcp handshake rejected ({}): {}",
            ack.error_code, ack.error_msg
        )));
    }
    Ok(ack.session_id)
}

fn dial_mcp_session_classified(
    socket_path: &Path,
    client_name: &str,
    logical_session_id: &str,
) -> Result<(Arc<DaemonSocket>, BufReader<SocketReader>), DialMcpError> {
    if socket_path.as_os_str().is_empty() {
        return Err(DialMcpError::Fatal("daemon socket 路径为空".to_string()));
    }
    let sock = match DaemonSocket::connect(socket_path, Some(Duration::from_secs(5))) {
        Ok(s) => Arc::new(s),
        Err(e) => {
            if is_fatal_socket_path_error(&e) {
                return Err(DialMcpError::Fatal(e));
            }
            return Err(DialMcpError::Transient(e));
        }
    };
    let handshake = json!({
        "version": 1,
        "mode": "mcp",
        "cwd": "",
        "client": client_name,
        "pid": std::process::id(),
        "logical_session_id": logical_session_id,
    });
    write_json_line(&sock, &handshake).map_err(DialMcpError::Transient)?;

    let mut reader = BufReader::new(SocketReader::new(Arc::clone(&sock)));
    let ack_line = read_json_line(&mut reader).map_err(DialMcpError::Transient)?;
    let _session_id = classify_dial_mcp_handshake_ack(&ack_line)?;

    // Clear initial handshake timeouts so idle streaming sessions never time out on blocking reads.
    sock.clear_timeouts();
    Ok((sock, reader))
}

#[allow(dead_code)]
fn dial_mcp_session(
    socket_path: &Path,
    client_name: &str,
    logical_session_id: &str,
) -> Result<(Arc<DaemonSocket>, BufReader<SocketReader>), String> {
    dial_mcp_session_classified(socket_path, client_name, logical_session_id)
        .map_err(DialMcpError::into_message)
}

fn bridge_env_path(runtime: &BridgeRuntimePaths, key: &str) -> Option<PathBuf> {
    runtime
        .env_vars
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BridgeDaemonInitState {
    Initializing(u32),
    Failed(String),
    Serving,
    InactiveOrDeadPid,
}

fn inspect_bridge_daemon_init_state(runtime: &BridgeRuntimePaths) -> BridgeDaemonInitState {
    let Some(state_path) = bridge_env_path(runtime, "GORTEX_DAEMON_STATEFILE") else {
        return BridgeDaemonInitState::InactiveOrDeadPid;
    };
    let Ok(content) = fs::read_to_string(state_path) else {
        return BridgeDaemonInitState::InactiveOrDeadPid;
    };
    let Ok(val) = serde_json::from_str::<Value>(&content) else {
        return BridgeDaemonInitState::InactiveOrDeadPid;
    };
    let phase = val
        .get("startup_phase")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let startup_error = val
        .get("startup_error")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    if phase == "failed" || !startup_error.is_empty() {
        return BridgeDaemonInitState::Failed(if startup_error.is_empty() {
            "daemon reported failed phase".to_string()
        } else {
            startup_error.to_string()
        });
    }
    let pid = val.get("pid").and_then(|v| v.as_u64()).map(|n| n as u32);
    if matches!(phase, "migrating" | "opening_store" | "starting") {
        if let Some(p) = pid.filter(|&p| is_pid_alive(p)) {
            return BridgeDaemonInitState::Initializing(p);
        }
    }
    if phase == "serving" && pid.map(is_pid_alive).unwrap_or(false) {
        return BridgeDaemonInitState::Serving;
    }
    BridgeDaemonInitState::InactiveOrDeadPid
}

fn bridge_daemon_is_actively_initializing(runtime: &BridgeRuntimePaths) -> bool {
    matches!(
        inspect_bridge_daemon_init_state(runtime),
        BridgeDaemonInitState::Initializing(_)
    )
}

fn cleanup_stale_bridge_daemon_runtime_files(runtime: &BridgeRuntimePaths) {
    if !GortexService::find_live_gortex_daemon_pids(&runtime.install_root).is_empty() {
        return;
    }
    if !runtime.socket_path.as_os_str().is_empty() && runtime.socket_path.exists() {
        let _ = fs::remove_file(&runtime.socket_path);
    }
    for key in ["GORTEX_DAEMON_PIDFILE", "GORTEX_DAEMON_STATEFILE"] {
        if let Some(p) = bridge_env_path(runtime, key) {
            if p.exists() {
                let _ = fs::remove_file(p);
            }
        }
    }
}

enum BridgeDaemonSpawnOutcome {
    Ready,
    AlreadyActive,
    Spawned,
}

fn try_spawn_bridge_daemon_if_needed(
    exe_path: &Path,
    runtime: &BridgeRuntimePaths,
) -> Result<BridgeDaemonSpawnOutcome, String> {
    let _lock = GortexService::acquire_daemon_start_lock(&runtime.install_root);
    if !runtime.socket_path.as_os_str().is_empty() {
        match query_daemon_probe_outcome(&runtime.socket_path) {
            DaemonProbeOutcome::Ready(_) => return Ok(BridgeDaemonSpawnOutcome::Ready),
            DaemonProbeOutcome::ProtocolError(e) => {
                return Err(format!("Gortex daemon 探针异常: {}", e));
            }
            DaemonProbeOutcome::TransientNotReady(_) => {}
        }
    }
    if bridge_daemon_is_actively_initializing(runtime) {
        return Ok(BridgeDaemonSpawnOutcome::AlreadyActive);
    }
    if !GortexService::find_live_gortex_daemon_pids(&runtime.install_root).is_empty() {
        GortexService::wait_for_daemon_bootstrap_signal(
            &runtime.install_root,
            Duration::from_millis(1200),
        );
        if !runtime.socket_path.as_os_str().is_empty() {
            match query_daemon_probe_outcome(&runtime.socket_path) {
                DaemonProbeOutcome::Ready(_) => return Ok(BridgeDaemonSpawnOutcome::Ready),
                DaemonProbeOutcome::ProtocolError(e) => {
                    return Err(format!("Gortex daemon 探针异常: {}", e));
                }
                DaemonProbeOutcome::TransientNotReady(_) => {}
            }
        }
        if bridge_daemon_is_actively_initializing(runtime)
            || !GortexService::find_live_gortex_daemon_pids(&runtime.install_root).is_empty()
        {
            return Ok(BridgeDaemonSpawnOutcome::AlreadyActive);
        }
    }

    cleanup_stale_bridge_daemon_runtime_files(runtime);
    spawn_gortex_daemon_detached(exe_path, &runtime.install_root, &runtime.env_vars)?;
    GortexService::wait_for_daemon_bootstrap_signal(
        &runtime.install_root,
        Duration::from_millis(1200),
    );
    Ok(BridgeDaemonSpawnOutcome::Spawned)
}

fn spawn_gortex_daemon_detached(
    exe_path: &Path,
    install_root: &Path,
    env_vars: &[(String, String)],
) -> Result<(), String> {
    let spawn_with_flags = |flags: u32| -> std::io::Result<std::process::Child> {
        let mut cmd = Command::new(exe_path);
        cmd.args(["daemon", "start", "--detach"]);
        if install_root.is_dir() {
            cmd.current_dir(install_root);
        }
        for (k, v) in env_vars {
            cmd.env(k, v);
        }
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::null());
        cmd.stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(flags);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = flags;
        cmd.spawn()
    };

    // CREATE_NO_WINDOW (0x08000000) | CREATE_NEW_PROCESS_GROUP (0x00000200) | CREATE_BREAKAWAY_FROM_JOB (0x01000000)
    let breakaway_flags = 0x08000000 | 0x00000200 | 0x01000000;
    let fallback_flags = 0x08000000 | 0x00000200;

    match spawn_with_flags(breakaway_flags) {
        Ok(_) => Ok(()),
        Err(_) => spawn_with_flags(fallback_flags)
            .map(|_| ())
            .map_err(|e| format!("后台拉起 gortex daemon 失败: {}", e)),
    }
}

fn ensure_daemon_ready_for_bridge(
    exe_path: &Path,
    runtime: &BridgeRuntimePaths,
    max_wait: Duration,
    abort_flag: Option<&AtomicBool>,
) -> Result<(), String> {
    if abort_flag.map(|f| f.load(Ordering::SeqCst)).unwrap_or(false) {
        return Err("MCP 客户端已断开连接，终止等待 daemon 启动".to_string());
    }
    if !runtime.socket_path.as_os_str().is_empty() {
        match query_daemon_probe_outcome(&runtime.socket_path) {
            DaemonProbeOutcome::Ready(_) => return Ok(()),
            DaemonProbeOutcome::ProtocolError(e) => {
                return Err(format!("Gortex daemon 探针异常: {}", e));
            }
            DaemonProbeOutcome::TransientNotReady(_) => {}
        }
    }

    for sub in ["config", "data", "cache", "run"] {
        let _ = fs::create_dir_all(runtime.install_root.join(sub));
    }

    const DAEMON_SPAWN_GRACE: Duration = Duration::from_secs(10);
    const MAX_RESPAWN_ON_CRASH: u8 = 1;

    let mut last_spawn_instant: Option<Instant> = None;
    let mut saw_active_init = false;
    match try_spawn_bridge_daemon_if_needed(exe_path, runtime)? {
        BridgeDaemonSpawnOutcome::Ready => return Ok(()),
        BridgeDaemonSpawnOutcome::AlreadyActive => {
            saw_active_init = true;
        }
        BridgeDaemonSpawnOutcome::Spawned => {
            last_spawn_instant = Some(Instant::now());
        }
    }

    let mut non_init_deadline = Instant::now() + max_wait;
    let mut respawn_attempts: u8 = 0;
    let mut consecutive_protocol_errors: u8 = 0;
    let mut last_err = String::from("daemon socket not ready");

    loop {
        if abort_flag.map(|f| f.load(Ordering::SeqCst)).unwrap_or(false) {
            return Err("MCP 客户端已断开连接，终止等待 daemon 就绪".to_string());
        }
        if !runtime.socket_path.as_os_str().is_empty() {
            match query_daemon_probe_outcome(&runtime.socket_path) {
                DaemonProbeOutcome::Ready(_) => return Ok(()),
                DaemonProbeOutcome::TransientNotReady(e) => {
                    consecutive_protocol_errors = 0;
                    last_err = e;
                }
                DaemonProbeOutcome::ProtocolError(e) => {
                    if is_fatal_socket_path_error(&e) {
                        return Err(format!("Gortex daemon 探针路径无效: {}", e));
                    }
                    consecutive_protocol_errors = consecutive_protocol_errors.saturating_add(1);
                    last_err = e.clone();
                    if consecutive_protocol_errors >= 3 {
                        return Err(format!("Gortex daemon 探针协议异常: {}", e));
                    }
                }
            }
        }
        match inspect_bridge_daemon_init_state(runtime) {
            BridgeDaemonInitState::Initializing(_) => {
                saw_active_init = true;
                // daemon 正在迁移或打开数据库且进程存活：无硬时间上限，高频巡检直到就绪或进程退出
                non_init_deadline = Instant::now() + max_wait;
            }
            BridgeDaemonInitState::Failed(err) => {
                return Err(format!("Gortex daemon 启动失败: {}", err));
            }
            BridgeDaemonInitState::Serving => {
                if runtime.socket_path.as_os_str().is_empty() {
                    return Ok(());
                }
                if Instant::now() >= non_init_deadline {
                    return Err(format!(
                        "Gortex daemon 状态为 serving 但控制探针不可达: {}",
                        last_err
                    ));
                }
            }
            BridgeDaemonInitState::InactiveOrDeadPid => {
                let live_daemon_alive =
                    !GortexService::find_live_gortex_daemon_pids(&runtime.install_root).is_empty();
                let spawn_grace_active = last_spawn_instant
                    .map(|t| t.elapsed() < DAEMON_SPAWN_GRACE)
                    .unwrap_or(false)
                    && live_daemon_alive;
                if !spawn_grace_active
                    && (saw_active_init || last_spawn_instant.is_some())
                    && !live_daemon_alive
                {
                    if respawn_attempts < MAX_RESPAWN_ON_CRASH {
                        match try_spawn_bridge_daemon_if_needed(exe_path, runtime)? {
                            BridgeDaemonSpawnOutcome::Ready => return Ok(()),
                            BridgeDaemonSpawnOutcome::AlreadyActive => {
                                saw_active_init = true;
                                non_init_deadline = Instant::now() + max_wait;
                                std::thread::sleep(Duration::from_millis(200));
                                continue;
                            }
                            BridgeDaemonSpawnOutcome::Spawned => {
                                respawn_attempts += 1;
                                saw_active_init = false;
                                last_spawn_instant = Some(Instant::now());
                                non_init_deadline = Instant::now() + max_wait;
                                std::thread::sleep(Duration::from_millis(200));
                                continue;
                            }
                        }
                    } else {
                        return Err(format!("Gortex daemon 启动过程中意外退出: {}", last_err));
                    }
                }
                if !spawn_grace_active && Instant::now() >= non_init_deadline {
                    return Err(format!("等待 Gortex daemon 就绪超时: {}", last_err));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn ensure_daemon_and_dial_mcp(
    exe_path: &Path,
    runtime: &BridgeRuntimePaths,
    client_name: &str,
    logical_session_id: &str,
    abort_flag: Option<&AtomicBool>,
) -> Result<(Arc<DaemonSocket>, BufReader<SocketReader>), String> {
    if abort_flag.map(|f| f.load(Ordering::SeqCst)).unwrap_or(false) {
        return Err("MCP 客户端已断开连接".to_string());
    }
    match dial_mcp_session_classified(&runtime.socket_path, client_name, logical_session_id) {
        Ok(conn) => return Ok(conn),
        Err(DialMcpError::Fatal(e)) => return Err(e),
        Err(DialMcpError::Transient(_)) => {}
    }

    ensure_daemon_ready_for_bridge(exe_path, runtime, Duration::from_secs(45), abort_flag)?;

    let mut deadline = Instant::now() + Duration::from_secs(10);
    let mut last_err = String::new();
    while Instant::now() < deadline {
        if abort_flag.map(|f| f.load(Ordering::SeqCst)).unwrap_or(false) {
            return Err("MCP 客户端已断开连接".to_string());
        }
        match dial_mcp_session_classified(&runtime.socket_path, client_name, logical_session_id) {
            Ok(conn) => return Ok(conn),
            Err(DialMcpError::Fatal(e)) => return Err(e),
            Err(DialMcpError::Transient(e)) => last_err = e,
        }
        if matches!(
            inspect_bridge_daemon_init_state(runtime),
            BridgeDaemonInitState::Initializing(_)
        ) {
            deadline = Instant::now() + Duration::from_secs(10);
        }
        std::thread::sleep(Duration::from_millis(150));
    }

    Err(format!("连接 Gortex daemon MCP 超时: {}", last_err))
}

fn spawn_socket_reader_thread(
    conn_id: u64,
    mut reader: BufReader<SocketReader>,
    tx: Sender<RelayEvent>,
) {
    std::thread::spawn(move || {
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = tx.send(RelayEvent::DaemonClosed(conn_id));
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty()
                        && tx
                            .send(RelayEvent::FromDaemon(conn_id, trimmed.to_string()))
                            .is_err()
                    {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx.send(RelayEvent::DaemonClosed(conn_id));
                    break;
                }
            }
        }
    });
}

fn emit_stdout_line(stdout: &mut std::io::StdoutLock<'_>, line: &str) -> Result<(), String> {
    stdout
        .write_all(line.as_bytes())
        .and_then(|_| stdout.write_all(b"\n"))
        .and_then(|_| stdout.flush())
        .map_err(|e| format!("写入 MCP stdout 失败: {}", e))
}

fn emit_rpc_error(stdout: &mut std::io::StdoutLock<'_>, id: Value, message: &str) -> Result<(), String> {
    let err_payload = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": -32000,
            "message": message,
        }
    });
    let line = serde_json::to_string(&err_payload).map_err(|e| e.to_string())?;
    emit_stdout_line(stdout, &line)
}

/// Run bridge handshake/error rewrites and unbound inventory enrichment sequentially so
/// non-error `workspace` responses (e.g. `{"mode":"unbound","repos":[]}`) are not short-circuited.
pub fn apply_unbound_relay_response_pipeline_for_language<F>(
    language: PromptLanguage,
    raw_line: &str,
    rewrite_kind: Option<HandshakeRewriteKind>,
    intercept_kind: Option<InterceptKind>,
    enabled_docs: Option<&BTreeSet<String>>,
    host_cwd_hint: Option<&str>,
    inventory_loader: F,
) -> Option<String>
where
    F: FnOnce() -> TrackedInventory,
{
    let after_rewrite = rewrite_kind.and_then(|kind| {
        apply_mcp_response_rewrite_for_language(language, raw_line, kind, enabled_docs)
    });
    let current = after_rewrite.as_deref().unwrap_or(raw_line);
    if let Some(kind) = intercept_kind {
        if let Some(enriched) =
            rewrite_unbound_jsonrpc_response(current, kind, host_cwd_hint, inventory_loader)
        {
            return Some(enriched);
        }
    }
    after_rewrite
}

pub fn apply_unbound_relay_response_pipeline_with_docs<F>(
    raw_line: &str,
    rewrite_kind: Option<HandshakeRewriteKind>,
    intercept_kind: Option<InterceptKind>,
    enabled_docs: Option<&BTreeSet<String>>,
    host_cwd_hint: Option<&str>,
    inventory_loader: F,
) -> Option<String>
where
    F: FnOnce() -> TrackedInventory,
{
    apply_unbound_relay_response_pipeline_for_language(
        cached_bridge_prompt_language(),
        raw_line,
        rewrite_kind,
        intercept_kind,
        enabled_docs,
        host_cwd_hint,
        inventory_loader,
    )
}

fn run_unbound_global_relay(
    exe_path: &Path,
    agent: &str,
    host_cwd_hint: Option<&Path>,
    runtime: &BridgeRuntimePaths,
) -> ! {
    let client_name = normalize_daemon_client_name(agent);
    let logical_session_id = format!("bridge-{}-{}", std::process::id(), client_name);
    let host_cwd_str = host_cwd_hint
        .map(|p| clean_path_str(&p.to_string_lossy()))
        .filter(|s| !s.is_empty());

    let (tx, rx) = mpsc::channel::<RelayEvent>();
    let stdin_eof = Arc::new(AtomicBool::new(false));
    let stdin_tx = tx.clone();
    let stdin_eof_writer = Arc::clone(&stdin_eof);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    stdin_eof_writer.store(true, Ordering::SeqCst);
                    let _ = stdin_tx.send(RelayEvent::ClientEof);
                    break;
                }
                Ok(_) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if !trimmed.is_empty()
                        && stdin_tx
                            .send(RelayEvent::FromClient(trimmed.to_string()))
                            .is_err()
                    {
                        break;
                    }
                }
                Err(_) => {
                    stdin_eof_writer.store(true, Ordering::SeqCst);
                    let _ = stdin_tx.send(RelayEvent::ClientEof);
                    break;
                }
            }
        }
    });

    let (initial_sock, initial_reader) = match ensure_daemon_and_dial_mcp(
        exe_path,
        runtime,
        &client_name,
        &logical_session_id,
        Some(&stdin_eof),
    ) {
        Ok(c) => c,
        Err(e) => {
            if stdin_eof.load(Ordering::SeqCst) {
                std::process::exit(0);
            }
            eprintln!("[gortex-bridge] 全局未绑定中继连接失败: {}", e);
            std::process::exit(1);
        }
    };

    let mut current_conn_id: u64 = 1;
    let mut current_sock: Option<Arc<DaemonSocket>> = Some(initial_sock);
    spawn_socket_reader_thread(current_conn_id, initial_reader, tx.clone());

    let mut pending_intercepts: HashMap<String, InterceptKind> = HashMap::new();
    let mut pending_raw_ids: HashMap<String, Value> = HashMap::new();
    let mut pending_rewrites: HashMap<String, HandshakeRewriteKind> = HashMap::new();
    let mut suppressed_init_ids: HashSet<String> = HashSet::new();
    let mut init_frame: Option<String> = None;
    let mut initialized_frame: Option<String> = None;

    let stdout = std::io::stdout();
    let mut stdout_lock = stdout.lock();

    while let Ok(event) = rx.recv() {
        match event {
            RelayEvent::ClientEof => {
                if let Some(ref sock) = current_sock {
                    sock.shutdown_both();
                }
                break;
            }
            RelayEvent::DaemonClosed(closed_id) => {
                if closed_id == current_conn_id {
                    if let Some(sock) = current_sock.take() {
                        sock.shutdown_both();
                    }
                    for (_, raw_id) in pending_raw_ids.drain() {
                        let _ = emit_rpc_error(
                            &mut stdout_lock,
                            raw_id,
                            "Gortex daemon connection reset; please retry the tool call.",
                        );
                    }
                    pending_intercepts.clear();
                    pending_rewrites.clear();
                }
            }
            RelayEvent::FromDaemon(conn_id, line) => {
                if conn_id != current_conn_id {
                    continue;
                }
                let out_line = if let Ok(val) = serde_json::from_str::<Value>(&line) {
                    if let Some(id_key) = val.get("id").and_then(json_rpc_id_key) {
                        if suppressed_init_ids.remove(&id_key) {
                            continue;
                        }
                        pending_raw_ids.remove(&id_key);
                        let rewrite_kind = pending_rewrites.remove(&id_key);
                        let intercept_kind = pending_intercepts.remove(&id_key);
                        if rewrite_kind.is_some() || intercept_kind.is_some() {
                            let (prompt_language, enabled_docs) =
                                if rewrite_kind.is_some() {
                                    let (lang, docs) = load_cached_bridge_prompt_state();
                                    (lang, Some(docs))
                                } else {
                                    (PromptLanguage::default(), None)
                                };
                            apply_unbound_relay_response_pipeline_for_language(
                                prompt_language,
                                &line,
                                rewrite_kind,
                                intercept_kind,
                                enabled_docs.as_ref(),
                                host_cwd_str.as_deref(),
                                || {
                                    load_tracked_inventory(
                                        Some(&runtime.socket_path),
                                        &runtime.config_yaml_path,
                                        true,
                                    )
                                },
                            )
                            .unwrap_or(line)
                        } else {
                            line
                        }
                    } else {
                        line
                    }
                } else {
                    line
                };
                if emit_stdout_line(&mut stdout_lock, &out_line).is_err() {
                    break;
                }
            }
            RelayEvent::FromClient(line) => {
                let parsed = serde_json::from_str::<Value>(&line).ok();
                let req_id_opt = parsed.as_ref().and_then(|v| v.get("id")).cloned().filter(|v| !v.is_null());
                let req_method = parsed
                    .as_ref()
                    .and_then(|v| v.get("method"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();

                if req_method == "initialize" {
                    init_frame = Some(line.clone());
                } else if req_method == "notifications/initialized" {
                    initialized_frame = Some(line.clone());
                }

                if current_sock.is_none() {
                    match ensure_daemon_and_dial_mcp(
                        exe_path,
                        runtime,
                        &client_name,
                        &logical_session_id,
                        Some(&stdin_eof),
                    ) {
                        Ok((new_sock, new_reader)) => {
                            current_conn_id += 1;
                            spawn_socket_reader_thread(current_conn_id, new_reader, tx.clone());
                            if req_method != "initialize" {
                                if let Some(ref init) = init_frame {
                                    if let Ok(iv) = serde_json::from_str::<Value>(init) {
                                        if let Some(id_k) = iv.get("id").and_then(json_rpc_id_key) {
                                            suppressed_init_ids.insert(id_k);
                                        }
                                    }
                                    let _ = new_sock.write_all_bytes(format!("{}\n", init).as_bytes());
                                    if let Some(ref inited) = initialized_frame {
                                        let _ = new_sock.write_all_bytes(format!("{}\n", inited).as_bytes());
                                    }
                                }
                            }
                            current_sock = Some(new_sock);
                        }
                        Err(e) => {
                            if let Some(raw_id) = req_id_opt {
                                let _ = emit_rpc_error(
                                    &mut stdout_lock,
                                    raw_id,
                                    &format!("Gortex daemon unavailable: {}", e),
                                );
                            }
                            continue;
                        }
                    }
                }

                let mut recorded_id_key = None;
                if let Some(ref val) = parsed {
                    let enabled_docs = load_cached_bridge_prompt_docs();
                    if let Some((id_k, rewrite_kind)) =
                        classify_outbound_mcp_rewrite_with_docs(val, Some(&enabled_docs))
                    {
                        pending_rewrites.insert(id_k, rewrite_kind);
                    }
                    if let Some((id_k, kind)) = classify_intercept_request(val) {
                        pending_intercepts.insert(id_k.clone(), kind);
                    }
                    if let Some(raw_id) = req_id_opt.clone() {
                        if let Some(id_k) = json_rpc_id_key(&raw_id) {
                            pending_raw_ids.insert(id_k.clone(), raw_id);
                            recorded_id_key = Some(id_k);
                        }
                    }
                }

                let frame = format!("{}\n", line);
                let send_ok = current_sock
                    .as_ref()
                    .map(|s| s.write_all_bytes(frame.as_bytes()).is_ok())
                    .unwrap_or(false);
                if !send_ok {
                    if let Some(sock) = current_sock.take() {
                        sock.shutdown_both();
                    }
                    if let Some(id_k) = recorded_id_key {
                        pending_intercepts.remove(&id_k);
                        pending_raw_ids.remove(&id_k);
                        pending_rewrites.remove(&id_k);
                    }
                    if let Some(raw_id) = req_id_opt {
                        let _ = emit_rpc_error(
                            &mut stdout_lock,
                            raw_id,
                            "Failed to deliver MCP request to Gortex daemon.",
                        );
                    }
                }
            }
        }
    }

    std::process::exit(0);
}

fn spawn_bound_direct_mcp(
    exe_path: &Path,
    agent: &str,
    target_cwd: &Path,
    runtime: &BridgeRuntimePaths,
) -> ! {
    if let Err(e) = ensure_daemon_ready_for_bridge(exe_path, runtime, Duration::from_secs(45), None) {
        eprintln!("[gortex-bridge] 自动启动或等待 Gortex daemon 失败: {}", e);
    }
    let mut cmd = Command::new(exe_path);
    cmd.arg("mcp");
    cmd.current_dir(target_cwd);
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::inherit());

    for (k, v) in &runtime.env_vars {
        cmd.env(k, v);
    }

    let cwd_str = clean_path_str(&target_cwd.to_string_lossy());
    cmd.env("ANTIGRAVITY_WORKSPACE", &cwd_str);
    cmd.env("WORKSPACE", &cwd_str);
    cmd.env("PROJECT_DIR", &cwd_str);
    if !agent.is_empty() {
        let env_key = format!("{}_WORKSPACE", agent.to_uppercase().replace('-', "_"));
        cmd.env(env_key, &cwd_str);
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[gortex-bridge] Gortex 进程启动失败: {}", e);
            std::process::exit(1);
        }
    };

    let Some(mut child_stdin) = child.stdin.take() else {
        eprintln!("[gortex-bridge] 无法接管 Gortex stdin 管道");
        std::process::exit(1);
    };
    let Some(child_stdout) = child.stdout.take() else {
        eprintln!("[gortex-bridge] 无法接管 Gortex stdout 管道");
        std::process::exit(1);
    };

    let pending_rewrites: Arc<Mutex<HashMap<String, HandshakeRewriteKind>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let stdin_rewrites = Arc::clone(&pending_rewrites);
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let may_intercept = contains_bytes(&buf, b"\"initialize\"")
                        || contains_bytes(&buf, b"\"server/discover\"")
                        || contains_bytes(&buf, b"\"tools/list\"")
                        || contains_bytes(&buf, b"\"tools/call\"");
                    if may_intercept {
                        if let Ok(val) = serde_json::from_slice::<Value>(&buf) {
                            let enabled_docs = load_cached_bridge_prompt_docs();
                            if let Some((id_k, kind)) =
                                classify_outbound_mcp_rewrite_with_docs(&val, Some(&enabled_docs))
                            {
                                if let Ok(mut map) = stdin_rewrites.lock() {
                                    map.insert(id_k, kind);
                                }
                            }
                        }
                    }
                    if child_stdin.write_all(&buf).is_err() || child_stdin.flush().is_err() {
                        break;
                    }
                }
            }
        }
        drop(child_stdin);
    });

    let stdout_rewrites = Arc::clone(&pending_rewrites);
    let stdout_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(child_stdout);
        let stdout = std::io::stdout();
        let mut stdout_lock = stdout.lock();
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let should_check = stdout_rewrites
                        .lock()
                        .map(|m| !m.is_empty())
                        .unwrap_or(false);
                    if should_check {
                        let trimmed = std::str::from_utf8(&buf)
                            .map(|s| s.trim_end_matches(['\r', '\n']))
                            .unwrap_or("");
                        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                            if let Some(id_k) = val.get("id").and_then(json_rpc_id_key) {
                                let matched_kind = stdout_rewrites
                                    .lock()
                                    .ok()
                                    .and_then(|mut m| m.remove(&id_k));
                                if let Some(kind) = matched_kind {
                                    let (prompt_language, enabled_docs) =
                                        load_cached_bridge_prompt_state();
                                    if let Some(rewritten) =
                                        apply_mcp_response_rewrite_for_language(
                                            prompt_language,
                                            trimmed,
                                            kind,
                                            Some(&enabled_docs),
                                        )
                                    {
                                        let _ = stdout_lock.write_all(rewritten.as_bytes());
                                        let _ = stdout_lock.write_all(b"\n");
                                        let _ = stdout_lock.flush();
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                    if stdout_lock.write_all(&buf).is_err() || stdout_lock.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    let _ = stdout_handle.join();
    match child.wait() {
        Ok(status) => std::process::exit(status.code().unwrap_or(0)),
        Err(e) => {
            eprintln!("[gortex-bridge] Gortex 进程等待失败: {}", e);
            std::process::exit(1);
        }
    }
}

pub fn run_gortex_bridge(args: &[String]) -> ! {
    let parsed = parse_bridge_args(args);
    let mut gortex_exe = parsed.gortex_exe;

    if gortex_exe.is_empty() {
        if let Ok(val) = std::env::var("GORTEX_EXECUTABLE") {
            gortex_exe = val;
        }
    }
    if gortex_exe.is_empty() {
        if let Some(m) = GortexService::get_managed_executable_path() {
            gortex_exe = m.to_string_lossy().to_string();
        }
    }
    if gortex_exe.is_empty() {
        gortex_exe = GortexService::get_executable_path().to_string_lossy().to_string();
    }

    let exe_path = PathBuf::from(&gortex_exe);
    if !exe_path.is_file() {
        eprintln!("[gortex-bridge] 未找到有效的 Gortex 可执行文件: {}", gortex_exe);
        std::process::exit(1);
    }

    let runtime = resolve_bridge_runtime_paths(&exe_path);
    let candidate_cwd = collect_candidate_cwd(&parsed.cwd);

    if let Some(ref cwd) = candidate_cwd {
        let inv = load_tracked_inventory(
            Some(&runtime.socket_path),
            &runtime.config_yaml_path,
            true,
        );
        let tracked_paths: Vec<String> = inv.repos.iter().map(|r| r.path.clone()).collect();
        if is_cwd_covered_or_contained(cwd, &tracked_paths) {
            spawn_bound_direct_mcp(&exe_path, &parsed.agent, cwd, &runtime);
        }
    }

    // No valid tracked project CWD (Antigravity Desktop, global Codex, 0 repos, or untracked dir):
    // connect with CWD="" via AF_UNIX global unbound relay instead of falling back to "1st repo".
    run_unbound_global_relay(&exe_path, &parsed.agent, candidate_cwd.as_deref(), &runtime);
}
