use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use tracing::{info, warn};

use super::integrations::{
    enabled_gortex_prompt_doc_set, ensure_codex_global_limits_at_path,
    ensure_omp_global_limits_at_path, global_mcp_entry_exists_at_path,
    gortex_builtin_prompt_body_for_docs, gortex_config_path, gortex_cursor_rule_path,
    gortex_omp_watch_config_path, gortex_prompt_paths, prompt_file_matches_language,
    prompt_markers_exist_at_path, remove_gortex_prompt,
    update_codex_mcp_config_owned_at_path, update_json_mcp_config_owned_at_path,
    upsert_gortex_prompt, GORTEX_AGENTS,
};
use super::prompt_language::{current_prompt_language, PromptLanguage};
use super::project_mcp::{
    ensure_project_gortex_docs_mode_with_filter, gortex_project_mcp_config_path,
    gortex_register_project_mcp_for_single_agent, project_cursor_rule_markers_exist,
    project_git_exclude_markers_exist, project_mcp_entry_exists, resolve_git_info_exclude_path,
    sync_project_git_exclude, upsert_project_cursor_rule_owned_with_docs,
    GORTEX_PROJECT_MCP_AGENTS,
};
use std::sync::OnceLock;

use super::service::{
    path_list_contains, paths_refer_same, GortexService, StoreQueryError, UntrackPatrolDispatch,
    UntrackPatrolSnapshot,
};
use super::types::{
    GortexPendingTask, GortexProjectInfo, GortexRepoFamily, GortexStoreRepoEntry,
};
use crate::common::windows::{canonicalize_clean, clean_path_str};

const GORTEX_WATCH_DEBOUNCE_MS: u64 = 100;
pub const GORTEX_USER_PATH_PATROL_INTERVAL: Duration = Duration::from_secs(300);

pub const GORTEX_PROJECT_EXCLUDE_PATTERNS: &[&str] = &[
    ".gortex/",
    "/.mcp.json",
    "/.cursor/mcp.json",
    "/.cursor/rules/gortex-workflow.mdc",
    "/.github/mcp.json",
    "/.codex/config.toml",
    "/.gemini/settings.json",
    "/opencode.json",
];

const GORTEX_LEGACY_PROJECT_EXCLUDE_PATTERNS: &[&str] = &[
    "/.github/copilot-instructions.md",
    "/.vscode/mcp.json",
    "/AGENTS.md",
    "/CLAUDE.md",
    "/GEMINI.md",
];

fn exclude_pattern_matches(existing: &str, target: &str) -> bool {
    let norm_e = existing.trim().trim_start_matches('/');
    let norm_t = target.trim().trim_start_matches('/');
    if norm_e == norm_t {
        return true;
    }
    if norm_t == ".gortex/" && (norm_e == ".gortex" || norm_e == ".gortex/**") {
        return true;
    }
    false
}

static RECONCILE_PAUSE_COUNT: AtomicUsize = AtomicUsize::new(0);
static RECONCILE_MUTEX: Mutex<()> = Mutex::new(());

pub struct ReconcilePauseGuard;

impl Drop for ReconcilePauseGuard {
    fn drop(&mut self) {
        let _ = RECONCILE_PAUSE_COUNT.try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
            Some(v.saturating_sub(1))
        });
    }
}

pub fn pause_reconcile() -> ReconcilePauseGuard {
    RECONCILE_PAUSE_COUNT.fetch_add(1, Ordering::SeqCst);
    drop(RECONCILE_MUTEX.lock());
    ReconcilePauseGuard
}

pub fn is_reconcile_paused() -> bool {
    RECONCILE_PAUSE_COUNT.load(Ordering::SeqCst) > 0
}

pub fn clean_gortex_project_slug(project_path: &str) -> String {
    let clean = clean_path_str(project_path);
    let p = Path::new(&clean);
    let mut base = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("project")
        .to_string();

    for sep in &["-0.", "-1.", "-2.", "-v", "@"] {
        if let Some(idx) = base.find(sep) {
            base.truncate(idx);
            break;
        }
    }

    let mut slug = String::new();
    for c in base.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
            slug.push(c);
        } else if c == '.' {
            slug.push('-');
        }
    }

    let trimmed = slug.trim_matches(|c| c == '-' || c == '_').to_lowercase();
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed
    }
}

pub fn ensure_gortex_watch_config(project: &str) -> Result<bool, String> {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    if !p.is_dir() {
        return Ok(false);
    }

    let yaml_path = p.join(".gortex.yaml");
    let content = if yaml_path.is_file() {
        fs::read_to_string(&yaml_path).unwrap_or_default()
    } else {
        String::new()
    };

    let mut doc: serde_yaml::Value = if content.trim().is_empty() {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    } else {
        serde_yaml::from_str(&content).unwrap_or_else(|_| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()))
    };

    let mut changed = false;

    if let serde_yaml::Value::Mapping(ref mut map) = doc {
        // 1. watch mapping
        let watch_key = serde_yaml::Value::String("watch".to_string());
        if !map.contains_key(&watch_key) || !map[&watch_key].is_mapping() {
            map.insert(watch_key.clone(), serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
            changed = true;
        }
        if let Some(watch_map) = map.get_mut(&watch_key).and_then(|v| v.as_mapping_mut()) {
            let enabled_key = serde_yaml::Value::String("enabled".to_string());
            if watch_map.get(&enabled_key) != Some(&serde_yaml::Value::Bool(true)) {
                watch_map.insert(enabled_key, serde_yaml::Value::Bool(true));
                changed = true;
            }
            let debounce_key = serde_yaml::Value::String("debounce_ms".to_string());
            let expected_debounce = serde_yaml::Value::Number(GORTEX_WATCH_DEBOUNCE_MS.into());
            if watch_map.get(&debounce_key) != Some(&expected_debounce) {
                watch_map.insert(debounce_key, expected_debounce);
                changed = true;
            }
        }

        // 2. search mapping
        let search_key = serde_yaml::Value::String("search".to_string());
        if !map.contains_key(&search_key) || !map[&search_key].is_mapping() {
            map.insert(search_key.clone(), serde_yaml::Value::Mapping(serde_yaml::Mapping::new()));
            changed = true;
        }
        if let Some(search_map) = map.get_mut(&search_key).and_then(|v| v.as_mapping_mut()) {
            let index_prose_key = serde_yaml::Value::String("index_prose".to_string());
            if search_map.get(&index_prose_key) != Some(&serde_yaml::Value::Bool(true)) {
                search_map.insert(index_prose_key, serde_yaml::Value::Bool(true));
                changed = true;
            }
        }

        // 3. workspace scalar
        let ws_key = serde_yaml::Value::String("workspace".to_string());
        let ws_val = serde_yaml::Value::String("default".to_string());
        if map.get(&ws_key) != Some(&ws_val) {
            map.insert(ws_key, ws_val);
            changed = true;
        }

        // 4. exclude sequence (prevent .gortex/ prompts and project-level MCP configs from polluting graph index)
        let exclude_key = serde_yaml::Value::String("exclude".to_string());
        if !map.get(&exclude_key).map(|v| v.is_sequence()).unwrap_or(false) {
            map.insert(exclude_key.clone(), serde_yaml::Value::Sequence(Vec::new()));
            changed = true;
        }
        if let Some(serde_yaml::Value::Sequence(ref mut seq)) = map.get_mut(&exclude_key) {
            let before_len = seq.len();
            seq.retain(|v| {
                !v.as_str()
                    .map(|s| {
                        GORTEX_LEGACY_PROJECT_EXCLUDE_PATTERNS
                            .iter()
                            .any(|&legacy| exclude_pattern_matches(s, legacy))
                    })
                    .unwrap_or(false)
            });
            if seq.len() != before_len {
                changed = true;
            }
            for &pattern in GORTEX_PROJECT_EXCLUDE_PATTERNS {
                let already = seq.iter().any(|v| {
                    v.as_str()
                        .map(|s| exclude_pattern_matches(s, pattern))
                        .unwrap_or(false)
                });
                if !already {
                    seq.push(serde_yaml::Value::String(pattern.to_string()));
                    changed = true;
                }
            }
        }
    }

    if changed || !yaml_path.is_file() {
        let serialized = serde_yaml::to_string(&doc).map_err(|e| format!("序列化 .gortex.yaml 失败: {}", e))?;
        fs::write(&yaml_path, serialized).map_err(|e| format!("写入 .gortex.yaml 失败: {}", e))?;
        return Ok(true);
    }

    Ok(false)
}

pub fn remove_managed_gortex_yaml(project: &str) -> Result<bool, String> {
    let clean = clean_path_str(project);
    let yaml_path = Path::new(&clean).join(".gortex.yaml");
    if !yaml_path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(&yaml_path).unwrap_or_default();
    let Ok(mut doc) = serde_yaml::from_str::<serde_yaml::Value>(&content) else {
        return Ok(false);
    };
    let Some(map) = doc.as_mapping_mut() else {
        return Ok(false);
    };

    let watch_key = serde_yaml::Value::String("watch".to_string());
    let search_key = serde_yaml::Value::String("search".to_string());
    let ws_key = serde_yaml::Value::String("workspace".to_string());
    let exclude_key = serde_yaml::Value::String("exclude".to_string());

    if let Some(serde_yaml::Value::Sequence(ref mut seq)) = map.get_mut(&exclude_key) {
        seq.retain(|v| {
            !v.as_str()
                .map(|s| {
                    GORTEX_PROJECT_EXCLUDE_PATTERNS
                        .iter()
                        .chain(GORTEX_LEGACY_PROJECT_EXCLUDE_PATTERNS.iter())
                        .any(|&p| s.trim() == p)
                })
                .unwrap_or(false)
        });
        if seq.is_empty() {
            map.remove(&exclude_key);
        }
    }
    map.remove(&watch_key);
    map.remove(&search_key);
    if map.get(&ws_key) == Some(&serde_yaml::Value::String("default".to_string())) {
        map.remove(&ws_key);
    }

    if map.is_empty() {
        let _ = fs::remove_file(&yaml_path);
        return Ok(true);
    }
    let serialized = serde_yaml::to_string(&doc).map_err(|e| format!("序列化 .gortex.yaml 失败: {}", e))?;
    fs::write(&yaml_path, serialized).map_err(|e| format!("写入 .gortex.yaml 失败: {}", e))?;
    Ok(true)
}

pub fn ensure_gortex_global_config_workspaces_at_path(
    path: &Path,
    default_workspace: &str,
    ui_projects: &[String],
    seed_missing_ui_projects: bool,
) -> Result<bool, String> {
    let ws_name = if default_workspace.is_empty() {
        "default"
    } else {
        default_workspace
    };

    let content = if path.is_file() {
        fs::read_to_string(path).unwrap_or_default()
    } else {
        String::new()
    };

    let mut doc: serde_yaml::Value = if content.trim().is_empty() {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    } else {
        serde_yaml::from_str(&content).unwrap_or_else(|_| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()))
    };

    let mut changed = false;

    let repos_key = serde_yaml::Value::String("repos".to_string());

    let mut ui_map = BTreeMap::new();
    for p in ui_projects {
        let clean = clean_path_str(p);
        if clean.is_empty() {
            continue;
        }
        let norm = clean.to_ascii_lowercase();
        ui_map.insert(norm, clean);
    }

    let mut new_repos = Vec::new();
    let mut seen_in_config = BTreeMap::new();

    if let serde_yaml::Value::Mapping(ref mut root_map) = doc {
        if let Some(existing_repos) = root_map.get(&repos_key).and_then(|v| v.as_sequence()) {
            for item in existing_repos {
                if let Some(item_map) = item.as_mapping() {
                    let raw_path = item_map
                        .get(serde_yaml::Value::String("path".to_string()))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let path_val = clean_path_str(raw_path);
                    let norm = path_val.to_ascii_lowercase();

                    if let Some(orig_ui_path) = ui_map.get(&norm) {
                        if !seen_in_config.contains_key(&norm) {
                            seen_in_config.insert(norm.clone(), true);
                            let mut updated_item = item_map.clone();

                            let path_k = serde_yaml::Value::String("path".to_string());
                            let path_v = serde_yaml::Value::String(orig_ui_path.clone());
                            if updated_item.get(&path_k) != Some(&path_v) {
                                updated_item.insert(path_k, path_v);
                                changed = true;
                            }

                            let ws_k = serde_yaml::Value::String("workspace".to_string());
                            let ws_v = serde_yaml::Value::String(ws_name.to_string());
                            if updated_item.get(&ws_k) != Some(&ws_v) {
                                updated_item.insert(ws_k, ws_v);
                                changed = true;
                            }

                            let proj_k = serde_yaml::Value::String("project".to_string());
                            let slug = clean_gortex_project_slug(orig_ui_path);
                            let slug_v = serde_yaml::Value::String(slug);
                            if updated_item.get(&proj_k) != Some(&slug_v) {
                                updated_item.insert(proj_k, slug_v);
                                changed = true;
                            }

                            new_repos.push(serde_yaml::Value::Mapping(updated_item));
                        } else {
                            changed = true;
                        }
                    } else if !norm.is_empty() && !seen_in_config.contains_key(&norm) {
                        // Preserve external repos tracked outside projects.json
                        seen_in_config.insert(norm, true);
                        new_repos.push(item.clone());
                    } else if norm.is_empty() {
                        new_repos.push(item.clone());
                    } else {
                        changed = true;
                    }
                } else {
                    new_repos.push(item.clone());
                }
            }
        }

        if seed_missing_ui_projects {
            for (norm, orig_ui_path) in &ui_map {
                if !seen_in_config.contains_key(norm) {
                    let mut item_map = serde_yaml::Mapping::new();
                    item_map.insert(
                        serde_yaml::Value::String("path".to_string()),
                        serde_yaml::Value::String(orig_ui_path.clone()),
                    );
                    item_map.insert(
                        serde_yaml::Value::String("workspace".to_string()),
                        serde_yaml::Value::String(ws_name.to_string()),
                    );
                    let slug = clean_gortex_project_slug(orig_ui_path);
                    item_map.insert(
                        serde_yaml::Value::String("project".to_string()),
                        serde_yaml::Value::String(slug),
                    );
                    new_repos.push(serde_yaml::Value::Mapping(item_map));
                    changed = true;
                }
            }
        }

        if !new_repos.is_empty() || root_map.contains_key(&repos_key) {
            root_map.insert(repos_key, serde_yaml::Value::Sequence(new_repos));
        }
    }

    if changed || (seed_missing_ui_projects && !ui_map.is_empty() && !path.is_file()) {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let serialized = serde_yaml::to_string(&doc).map_err(|e| format!("序列化 config.yaml 失败: {}", e))?;
        fs::write(path, serialized).map_err(|e| format!("写入 config.yaml 失败: {}", e))?;
        return Ok(true);
    }

    Ok(false)
}

pub fn read_gortex_config_repo_paths(path: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    if !path.is_file() {
        return out;
    }
    let Ok(content) = fs::read_to_string(path) else {
        return out;
    };
    let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&content) else {
        return out;
    };
    let Some(root_map) = doc.as_mapping() else {
        return out;
    };

    let mut push_repo_seq = |seq: &Vec<serde_yaml::Value>| {
        for item in seq {
            let Some(item_map) = item.as_mapping() else {
                continue;
            };
            let raw_path = item_map
                .get(serde_yaml::Value::String("path".to_string()))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let clean = clean_path_str(raw_path);
            if clean.is_empty() {
                continue;
            }
            let norm = clean.to_ascii_lowercase();
            if seen.insert(norm) {
                out.push(clean);
            }
        }
    };

    if let Some(repos) = root_map
        .get(serde_yaml::Value::String("repos".to_string()))
        .and_then(|v| v.as_sequence())
    {
        push_repo_seq(repos);
    }

    if let Some(projects) = root_map
        .get(serde_yaml::Value::String("projects".to_string()))
        .and_then(|v| v.as_mapping())
    {
        for (_, proj_val) in projects {
            if let Some(repos) = proj_val
                .as_mapping()
                .and_then(|m| m.get(serde_yaml::Value::String("repos".to_string())))
                .and_then(|v| v.as_sequence())
            {
                push_repo_seq(repos);
            }
        }
    }

    out
}

pub fn upsert_project_in_gortex_config(
    path: &Path,
    default_workspace: &str,
    project_path: &str,
) -> Result<bool, String> {
    let clean = clean_path_str(project_path);
    if clean.is_empty() {
        return Ok(false);
    }
    let ws_name = if default_workspace.is_empty() {
        "default"
    } else {
        default_workspace
    };
    let slug = clean_gortex_project_slug(&clean);

    let content = if path.is_file() {
        fs::read_to_string(path).unwrap_or_default()
    } else {
        String::new()
    };
    let mut doc: serde_yaml::Value = if content.trim().is_empty() {
        serde_yaml::Value::Mapping(serde_yaml::Mapping::new())
    } else {
        serde_yaml::from_str(&content)
            .unwrap_or_else(|_| serde_yaml::Value::Mapping(serde_yaml::Mapping::new()))
    };

    let mut changed = false;
    let repos_key = serde_yaml::Value::String("repos".to_string());
    if let serde_yaml::Value::Mapping(ref mut root_map) = doc {
        let mut repos = root_map
            .get(&repos_key)
            .and_then(|v| v.as_sequence())
            .cloned()
            .unwrap_or_default();

        let mut found = false;
        for item in repos.iter_mut() {
            if let Some(item_map) = item.as_mapping_mut() {
                let raw_path = item_map
                    .get(serde_yaml::Value::String("path".to_string()))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if clean_path_str(raw_path).eq_ignore_ascii_case(&clean) {
                    found = true;
                    let path_k = serde_yaml::Value::String("path".to_string());
                    let path_v = serde_yaml::Value::String(clean.clone());
                    if item_map.get(&path_k) != Some(&path_v) {
                        item_map.insert(path_k, path_v);
                        changed = true;
                    }
                    let ws_k = serde_yaml::Value::String("workspace".to_string());
                    let ws_v = serde_yaml::Value::String(ws_name.to_string());
                    if item_map.get(&ws_k) != Some(&ws_v) {
                        item_map.insert(ws_k, ws_v);
                        changed = true;
                    }
                    let proj_k = serde_yaml::Value::String("project".to_string());
                    let proj_v = serde_yaml::Value::String(slug.clone());
                    if item_map.get(&proj_k) != Some(&proj_v) {
                        item_map.insert(proj_k, proj_v);
                        changed = true;
                    }
                    break;
                }
            }
        }

        if !found {
            let mut item_map = serde_yaml::Mapping::new();
            item_map.insert(
                serde_yaml::Value::String("path".to_string()),
                serde_yaml::Value::String(clean),
            );
            item_map.insert(
                serde_yaml::Value::String("workspace".to_string()),
                serde_yaml::Value::String(ws_name.to_string()),
            );
            item_map.insert(
                serde_yaml::Value::String("project".to_string()),
                serde_yaml::Value::String(slug),
            );
            repos.push(serde_yaml::Value::Mapping(item_map));
            changed = true;
        }

        if changed {
            root_map.insert(repos_key, serde_yaml::Value::Sequence(repos));
        }
    }

    if changed || !path.is_file() {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let serialized =
            serde_yaml::to_string(&doc).map_err(|e| format!("序列化 config.yaml 失败: {}", e))?;
        fs::write(path, serialized).map_err(|e| format!("写入 config.yaml 失败: {}", e))?;
        return Ok(true);
    }

    Ok(false)
}

pub fn remove_project_from_gortex_config(path: &Path, project_path: &str) -> Result<bool, String> {
    let clean = clean_path_str(project_path);
    if clean.is_empty() || !path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(path).map_err(|e| format!("读取 config.yaml 失败: {}", e))?;
    if content.trim().is_empty() {
        return Ok(false);
    }
    let mut doc: serde_yaml::Value =
        serde_yaml::from_str(&content).map_err(|e| format!("解析 config.yaml 失败: {}", e))?;

    let mut changed = false;
    let repos_key = serde_yaml::Value::String("repos".to_string());
    if let serde_yaml::Value::Mapping(ref mut root_map) = doc {
        if let Some(existing) = root_map.get(&repos_key).and_then(|v| v.as_sequence()) {
            let mut filtered = Vec::with_capacity(existing.len());
            for item in existing {
                let matched = item
                    .as_mapping()
                    .and_then(|m| m.get(serde_yaml::Value::String("path".to_string())))
                    .and_then(|v| v.as_str())
                    .map(|raw| clean_path_str(raw).eq_ignore_ascii_case(&clean))
                    .unwrap_or(false);
                if matched {
                    changed = true;
                } else {
                    filtered.push(item.clone());
                }
            }
            if changed {
                root_map.insert(repos_key, serde_yaml::Value::Sequence(filtered));
            }
        }
    }

    if changed {
        let serialized =
            serde_yaml::to_string(&doc).map_err(|e| format!("序列化 config.yaml 失败: {}", e))?;
        fs::write(path, serialized).map_err(|e| format!("写入 config.yaml 失败: {}", e))?;
    }

    Ok(changed)
}

pub fn reload_gortex_daemon_async() {
    tokio::spawn(async {
        if is_reconcile_paused() {
            return;
        }
        if !GortexService::get_daemon_status().0 {
            return;
        }
        if let Some(exe) = GortexService::get_managed_executable_path() {
            if is_reconcile_paused() {
                return;
            }
            let _ = GortexService::run_gortex_command_with_timeout(
                Duration::from_secs(60),
                &exe,
                &["daemon", "reload"],
            )
            .await;
        }
    });
}

type FileStatSig = (SystemTime, u64);
type StoreDbStatSig = (Option<FileStatSig>, Option<FileStatSig>);

static LAST_CONFIG_MOD: Mutex<Option<FileStatSig>> = Mutex::new(None);
static LAST_PROJECTS_MOD: Mutex<Option<FileStatSig>> = Mutex::new(None);
static LAST_APP_CONFIG_MOD: Mutex<Option<FileStatSig>> = Mutex::new(None);
static LAST_STORE_DB_MOD: Mutex<Option<StoreDbStatSig>> = Mutex::new(None);
static TRACK_RECONCILE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
static PENDING_TRACK_MISS_COUNTS: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();
static PENDING_UNLOADED_TRACK_COUNTS: OnceLock<Mutex<HashMap<String, u8>>> = OnceLock::new();
static FOLLOWUP_STEADY_TRACKER: OnceLock<Mutex<FollowupSteadyTracker>> = OnceLock::new();

const PENDING_TRACK_GHOST_MISS_THRESHOLD: u8 = 3;
const PENDING_TRACK_UNLOADED_STALL_THRESHOLD: u8 = 5;
const FOLLOWUP_STEADY_DIFF_MAX_TICKS: u8 = 3;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FollowupSteadyTracker {
    pub last_diff_keys: Vec<String>,
    pub steady_ticks: u8,
    pub settled_paths: Vec<String>,
}

fn followup_steady_tracker() -> &'static Mutex<FollowupSteadyTracker> {
    FOLLOWUP_STEADY_TRACKER.get_or_init(|| Mutex::new(FollowupSteadyTracker::default()))
}

pub(super) fn clear_settled_steady_diffs() {
    let mut lock = followup_steady_tracker()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    *lock = FollowupSteadyTracker::default();
}

pub(super) fn is_settled_steady_path(path: &str) -> bool {
    let lock = followup_steady_tracker()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    path_list_contains(&lock.settled_paths, path)
}

fn track_reconcile_lock() -> &'static tokio::sync::Mutex<()> {
    TRACK_RECONCILE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn pending_track_miss_counts() -> &'static Mutex<HashMap<String, u8>> {
    PENDING_TRACK_MISS_COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_unloaded_track_counts() -> &'static Mutex<HashMap<String, u8>> {
    PENDING_UNLOADED_TRACK_COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn store_db_stat_sig(install_root: &Path) -> StoreDbStatSig {
    let store_dir = install_root.join("data").join("gortex").join("store");
    (
        file_stat_sig(&store_dir.join("store.sqlite")),
        file_stat_sig(&store_dir.join("store.sqlite-wal")),
    )
}

#[derive(Default)]
pub struct McpPatrolSnapshots {
    pub files: HashMap<PathBuf, (SystemTime, u64)>,
    pub prompt_language: Option<PromptLanguage>,
}

#[derive(Debug, Default, Clone)]
pub struct McpPatrolOutcome {
    pub healed_global: usize,
    pub healed_projects: usize,
    pub watch_changed: bool,
    pub warnings: Vec<String>,
}

static PATROL_SNAPSHOTS: Mutex<Option<McpPatrolSnapshots>> = Mutex::new(None);

fn file_stat_sig(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta.modified().ok()?;
    Some((mtime, meta.len()))
}

pub fn refresh_watch_enforcer_snapshots(config_path: &Path, registry_path: &Path) {
    let config_snap = file_stat_sig(config_path);
    if let Ok(mut lock) = LAST_CONFIG_MOD.lock() {
        *lock = config_snap;
    }

    let registry_snap = file_stat_sig(registry_path);
    if let Ok(mut lock) = LAST_PROJECTS_MOD.lock() {
        *lock = registry_snap;
    }

    let app_cfg_path = GortexService::app_config_path();
    let app_cfg_snap = file_stat_sig(&app_cfg_path);
    if let Ok(mut lock) = LAST_APP_CONFIG_MOD.lock() {
        *lock = app_cfg_snap;
    }
}

pub fn clear_mcp_patrol_snapshots() {
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        if let Some(ref mut snaps) = *lock {
            snaps.files.clear();
            snaps.prompt_language = None;
        }
    }
}

fn remove_project_snapshots_from(snaps: &mut McpPatrolSnapshots, project: &str) {
    let clean = clean_path_str(project);
    if clean.is_empty() {
        return;
    }
    let prefix = clean
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    let prefix_with_sep = format!("{}\\", prefix);
    snaps.files.retain(|p, _| {
        let s = clean_path_str(&p.to_string_lossy()).to_ascii_lowercase();
        s != prefix && !s.starts_with(&prefix_with_sep)
    });
}

pub fn invalidate_project_patrol_snapshots(project: &str) {
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        if let Some(ref mut snaps) = *lock {
            remove_project_snapshots_from(snaps, project);
        }
    }
}

pub fn invalidate_global_agent_patrol_snapshots(agent: &str) {
    let mut targets: Vec<PathBuf> = Vec::new();
    if let Some(p) = gortex_config_path(agent) {
        targets.push(p);
    }
    for p in gortex_prompt_paths(agent) {
        targets.push(p);
    }
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        if let Some(ref mut snaps) = *lock {
            for t in targets {
                snaps.files.remove(&t);
            }
        }
    }
}

pub fn warm_global_agent_patrol_snapshots(agent: &str) {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(p) = gortex_config_path(agent) {
        paths.push(p);
    }
    for p in gortex_prompt_paths(agent) {
        paths.push(p);
    }
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        let snaps = lock.get_or_insert_with(McpPatrolSnapshots::default);
        for p in paths {
            if let Some(sig) = file_stat_sig(&p) {
                snaps.files.insert(p, sig);
            } else {
                snaps.files.remove(&p);
            }
        }
    }
}

fn insert_project_snapshots(snaps: &mut McpPatrolSnapshots, proj: &str) {
    if !Path::new(proj).is_dir() {
        return;
    }
    let yaml_path = Path::new(proj).join(".gortex.yaml");
    if let Some(sig) = file_stat_sig(&yaml_path) {
        snaps.files.insert(yaml_path, sig);
    }
    let cursor_rule = gortex_cursor_rule_path(proj);
    if let Some(sig) = file_stat_sig(&cursor_rule) {
        snaps.files.insert(cursor_rule, sig);
    }
    for agent in GORTEX_PROJECT_MCP_AGENTS {
        if let Some(p) = gortex_project_mcp_config_path(agent, proj) {
            if let Some(sig) = file_stat_sig(&p) {
                snaps.files.insert(p, sig);
            }
        }
    }
    if let Some(exclude_path) = resolve_git_info_exclude_path(proj) {
        if let Some(sig) = file_stat_sig(&exclude_path) {
            snaps.files.insert(exclude_path, sig);
        }
    }
}

pub fn warm_project_patrol_snapshots(project: &str) {
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        let snaps = lock.get_or_insert_with(McpPatrolSnapshots::default);
        remove_project_snapshots_from(snaps, project);
        insert_project_snapshots(snaps, project);
    }
}

/// 刷新已知全局和已 track 项目配置文件的 `(mtime, len)` 快照，避免刚写入后下轮巡检重读。
pub fn warm_mcp_patrol_snapshots(tracked_projects: &[String]) {
    let mut next = McpPatrolSnapshots::default();
    for agent in GORTEX_AGENTS {
        if let Some(p) = gortex_config_path(agent) {
            if let Some(sig) = file_stat_sig(&p) {
                next.files.insert(p, sig);
            }
        }
        for p in gortex_prompt_paths(agent) {
            if let Some(sig) = file_stat_sig(&p) {
                next.files.insert(p, sig);
            }
        }
    }
    for proj in tracked_projects {
        insert_project_snapshots(&mut next, proj);
    }
    next.prompt_language = Some(current_prompt_language());
    if let Ok(mut lock) = PATROL_SNAPSHOTS.lock() {
        *lock = Some(next);
    }
}

#[derive(Debug, Clone)]
pub struct GlobalMcpPatrolTarget {
    pub agent: String,
    pub config_path: PathBuf,
    pub enabled: bool,
    pub available: bool,
}

#[derive(Debug, Clone)]
pub struct GlobalPromptPatrolTarget {
    pub path: PathBuf,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct ProjectMcpPatrolTarget {
    pub project_path: String,
    pub enabled: bool,
}

pub fn gortex_watch_yaml_keys_exist(yaml_path: &Path) -> bool {
    if !yaml_path.is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(yaml_path) else {
        return false;
    };
    let Ok(serde_yaml::Value::Mapping(map)) = serde_yaml::from_str::<serde_yaml::Value>(&content) else {
        return false;
    };
    let has_watch = map
        .get(serde_yaml::Value::String("watch".to_string()))
        .map(|v| v.is_mapping())
        .unwrap_or(false);
    let has_exclude = map
        .get(serde_yaml::Value::String("exclude".to_string()))
        .map(|v| v.is_sequence())
        .unwrap_or(false);
    has_watch && has_exclude
}

/// 极低耗能按项独立巡检（纯路径参数化版本，便于单测）：
/// - 各平台开关、各项目级开关完全独立：未开启的平台或项目直接跳过；
/// - 仅对 `enabled && available` 的平台巡检并自愈其全局 MCP 与提示词（未安装/无默认配置的平台不擅自新建文件）；
/// - 开启项对文件先做 `(mtime, len)` 快照短路，未变更零读取；
/// - 仅在文件消失或 `(mtime, len)` 变化且 Gortex 条目/标记被移除时补上（不核对正文内容）；
/// - `.gortex/*.md` 仅做 `is_file()` 存在性检查，缺失才补写。
pub fn reconcile_mcp_patrol_at_paths(
    exe_str: &str,
    install_root: &Path,
    project_targets: &[ProjectMcpPatrolTarget],
    global_mcp_targets: &[GlobalMcpPatrolTarget],
    global_prompt_targets: &[GlobalPromptPatrolTarget],
    snapshots: &mut McpPatrolSnapshots,
) -> McpPatrolOutcome {
    reconcile_mcp_patrol_at_paths_with_prompt_docs(
        exe_str,
        install_root,
        project_targets,
        global_mcp_targets,
        global_prompt_targets,
        snapshots,
        None,
    )
}

pub fn reconcile_mcp_patrol_at_paths_with_prompt_docs(
    exe_str: &str,
    install_root: &Path,
    project_targets: &[ProjectMcpPatrolTarget],
    global_mcp_targets: &[GlobalMcpPatrolTarget],
    global_prompt_targets: &[GlobalPromptPatrolTarget],
    snapshots: &mut McpPatrolSnapshots,
    enabled_prompt_docs: Option<&BTreeSet<String>>,
) -> McpPatrolOutcome {
    let mut outcome = McpPatrolOutcome::default();
    let any_active = global_mcp_targets.iter().any(|t| t.enabled)
        || global_prompt_targets.iter().any(|t| t.active)
        || project_targets.iter().any(|p| p.enabled);
    if !any_active {
        snapshots.files.clear();
        snapshots.prompt_language = None;
        return outcome;
    }

    let expected_prompt_language = current_prompt_language();
    if snapshots.prompt_language != Some(expected_prompt_language) {
        snapshots.files.clear();
        snapshots.prompt_language = Some(expected_prompt_language);
    }

    // 1. 各平台全局 MCP 配置独立巡检（仅当平台已开启且本机检测到平台存在时巡检）
    for target in global_mcp_targets {
        if !target.enabled || !target.available {
            snapshots.files.remove(&target.config_path);
            continue;
        }
        let cfg_path = &target.config_path;
        let current_sig = file_stat_sig(cfg_path);
        let need_check = match (current_sig, snapshots.files.get(cfg_path)) {
            (None, _) => true,
            (Some(cur), Some(prev)) if cur == *prev => false,
            (Some(_), _) => true,
        };
        if !need_check {
            continue;
        }
        let exists = global_mcp_entry_exists_at_path(&target.agent, cfg_path);
        if !exists {
            let res = if target.agent == "codex" {
                update_codex_mcp_config_owned_at_path(cfg_path, exe_str, install_root, false)
            } else {
                update_json_mcp_config_owned_at_path(&target.agent, cfg_path, exe_str, install_root, false)
            };
            match res {
                Ok(_) => outcome.healed_global += 1,
                Err(e) => outcome.warnings.push(format!("{} 全局 MCP 自愈: {}", target.agent, e)),
            }
        }
        if let Some(after_sig) = file_stat_sig(cfg_path) {
            snapshots.files.insert(cfg_path.clone(), after_sig);
        } else {
            snapshots.files.remove(cfg_path);
        }
    }

    // 2. 各平台全局内置提示词独立巡检（共享路径如 ~/.gemini/GEMINI.md 在任意一方激活时巡检）
    let builtin_body = gortex_builtin_prompt_body_for_docs(enabled_prompt_docs);
    for target in global_prompt_targets {
        if !target.active {
            snapshots.files.remove(&target.path);
            continue;
        }
        let prompt_path = &target.path;
        let current_sig = file_stat_sig(prompt_path);
        let need_check = match (current_sig, snapshots.files.get(prompt_path)) {
            (None, _) => true,
            (Some(cur), Some(prev)) if cur == *prev => false,
            (Some(_), _) => true,
        };
        if !need_check {
            continue;
        }
        if !prompt_markers_exist_at_path(prompt_path)
            || !prompt_file_matches_language(prompt_path, expected_prompt_language)
        {
            let _ = remove_gortex_prompt(prompt_path, "");
            match upsert_gortex_prompt(prompt_path, &builtin_body) {
                Ok((true, _)) => outcome.healed_global += 1,
                Ok((false, _)) => {}
                Err(e) => outcome.warnings.push(format!("全局提示词自愈 ({}): {}", prompt_path.display(), e)),
            }
        }
        if let Some(after_sig) = file_stat_sig(prompt_path) {
            snapshots.files.insert(prompt_path.clone(), after_sig);
        } else {
            snapshots.files.remove(prompt_path);
        }
    }

    // 3. 已启用项目级 MCP 的项目独立巡检
    for proj_target in project_targets {
        let proj = proj_target.project_path.as_str();
        if !proj_target.enabled {
            remove_project_snapshots_from(snapshots, proj);
            continue;
        }
        if !Path::new(proj).is_dir() {
            continue;
        }

        // 3a. `.gortex/` 目录与已启用 `.md` 文档（仅检查文件存在，缺失补写、已禁用清理）
        let doc_warns = ensure_project_gortex_docs_mode_with_filter(
            proj,
            install_root,
            false,
            enabled_prompt_docs,
        );
        outcome.warnings.extend(doc_warns);

        // 3b. `.gortex.yaml`
        let yaml_path = Path::new(proj).join(".gortex.yaml");
        let yaml_sig = file_stat_sig(&yaml_path);
        let yaml_need_check = match (yaml_sig, snapshots.files.get(&yaml_path)) {
            (None, _) => true,
            (Some(cur), Some(prev)) if cur == *prev => false,
            (Some(_), _) => true,
        };
        if yaml_need_check {
            if !gortex_watch_yaml_keys_exist(&yaml_path) {
                match ensure_gortex_watch_config(proj) {
                    Ok(true) => {
                        outcome.watch_changed = true;
                        outcome.healed_projects += 1;
                    }
                    Ok(false) => {}
                    Err(e) => outcome.warnings.push(format!("项目 .gortex.yaml 自愈 ({}): {}", proj, e)),
                }
            }
            if let Some(after_sig) = file_stat_sig(&yaml_path) {
                snapshots.files.insert(yaml_path, after_sig);
            }
        }

        // 3c. Cursor 项目规则 `.cursor/rules/gortex-workflow.mdc`
        let cursor_rule = gortex_cursor_rule_path(proj);
        let rule_sig = file_stat_sig(&cursor_rule);
        let rule_need_check = match (rule_sig, snapshots.files.get(&cursor_rule)) {
            (None, _) => true,
            (Some(cur), Some(prev)) if cur == *prev => false,
            (Some(_), _) => true,
        };
        if rule_need_check {
            if !project_cursor_rule_markers_exist(&cursor_rule)
                || !prompt_file_matches_language(&cursor_rule, expected_prompt_language)
            {
                let w = upsert_project_cursor_rule_owned_with_docs(
                    proj,
                    install_root,
                    enabled_prompt_docs,
                );
                if w.is_empty() {
                    outcome.healed_projects += 1;
                } else {
                    outcome.warnings.extend(w);
                }
            }
            if let Some(after_sig) = file_stat_sig(&cursor_rule) {
                snapshots.files.insert(cursor_rule, after_sig);
            }
        }

        // 3d. 项目级 MCP（6 个平台）
        for agent in GORTEX_PROJECT_MCP_AGENTS {
            let Some(cfg_path) = gortex_project_mcp_config_path(agent, proj) else {
                continue;
            };
            let cur_sig = file_stat_sig(&cfg_path);
            let need_check = match (cur_sig, snapshots.files.get(&cfg_path)) {
                (None, _) => true,
                (Some(cur), Some(prev)) if cur == *prev => false,
                (Some(_), _) => true,
            };
            if !need_check {
                continue;
            }
            if !project_mcp_entry_exists(agent, &cfg_path) {
                let w = gortex_register_project_mcp_for_single_agent(
                    proj,
                    agent,
                    exe_str,
                    install_root,
                    None,
                );
                if w.is_empty() {
                    outcome.healed_projects += 1;
                } else {
                    outcome.warnings.extend(w);
                }
            }
            if let Some(after_sig) = file_stat_sig(&cfg_path) {
                snapshots.files.insert(cfg_path, after_sig);
            }
        }

        // 3e. `.git/info/exclude`
        if let Some(exclude_path) = resolve_git_info_exclude_path(proj) {
            let cur_sig = file_stat_sig(&exclude_path);
            let need_check = match (cur_sig, snapshots.files.get(&exclude_path)) {
                (None, _) => true,
                (Some(cur), Some(prev)) if cur == *prev => false,
                (Some(_), _) => true,
            };
            if need_check {
                if !project_git_exclude_markers_exist(&exclude_path) {
                    match sync_project_git_exclude(proj, false) {
                        Ok(true) => outcome.healed_projects += 1,
                        Ok(false) => {}
                        Err(e) => outcome.warnings.push(format!(".git/info/exclude 自愈 ({}): {}", proj, e)),
                    }
                }
                if let Some(after_sig) = file_stat_sig(&exclude_path) {
                    snapshots.files.insert(exclude_path, after_sig);
                }
            }
        }
    }

    outcome
}

fn collect_live_patrol_targets(
    cfg: &crate::common::AppConfig,
    projects: &[String],
) -> (
    Vec<GlobalMcpPatrolTarget>,
    Vec<GlobalPromptPatrolTarget>,
    Vec<ProjectMcpPatrolTarget>,
) {
    let mut availability: BTreeMap<&'static str, bool> = BTreeMap::new();
    let mut global_mcp_targets = Vec::new();
    for &agent in GORTEX_AGENTS {
        let enabled = cfg.is_platform_mcp_enabled(agent);
        let available = if enabled {
            super::integrations::gortex_agent_available(agent)
        } else {
            false
        };
        availability.insert(agent, available);
        if let Some(p) = gortex_config_path(agent) {
            global_mcp_targets.push(GlobalMcpPatrolTarget {
                agent: agent.to_string(),
                config_path: p,
                enabled,
                available,
            });
        }
    }

    let mut prompt_map: BTreeMap<String, (PathBuf, bool)> = BTreeMap::new();
    for &agent in GORTEX_AGENTS {
        let active = cfg.is_platform_mcp_enabled(agent)
            && availability.get(agent).copied().unwrap_or(false);
        for p in gortex_prompt_paths(agent) {
            let key = clean_path_str(&p.to_string_lossy()).to_ascii_lowercase();
            let entry = prompt_map.entry(key).or_insert((p, false));
            entry.1 = entry.1 || active;
        }
    }
    let global_prompt_targets: Vec<GlobalPromptPatrolTarget> = prompt_map
        .into_values()
        .map(|(path, active)| GlobalPromptPatrolTarget { path, active })
        .collect();

    let project_targets: Vec<ProjectMcpPatrolTarget> = projects
        .iter()
        .map(|p| ProjectMcpPatrolTarget {
            project_path: p.clone(),
            enabled: cfg.is_project_mcp_enabled(p),
        })
        .collect();

    (global_mcp_targets, global_prompt_targets, project_targets)
}

pub fn reconcile_mcp_patrol_once() -> McpPatrolOutcome {
    if is_reconcile_paused() {
        return McpPatrolOutcome::default();
    }
    let Ok(_reconcile_guard) = RECONCILE_MUTEX.try_lock() else {
        return McpPatrolOutcome::default();
    };
    if is_reconcile_paused() {
        return McpPatrolOutcome::default();
    }

    let cfg = GortexService::read_app_config();
    if !cfg.has_any_patrol_target() {
        clear_mcp_patrol_snapshots();
        return McpPatrolOutcome::default();
    }

    let Some(exe) = GortexService::get_managed_executable_path() else {
        return McpPatrolOutcome::default();
    };
    let install_root = GortexService::get_install_dir();
    let exe_str = exe.to_string_lossy().to_string();
    let mut projects = GortexService::get_tracked_projects();
    for (proj_key, &enabled) in &cfg.gortex_project_mcp_switches {
        if enabled && !path_list_contains(&projects, proj_key) {
            projects.push(proj_key.clone());
        }
    }
    projects.retain(|p| !GortexService::is_untrack_suppressed(p));
    let (global_mcp_targets, global_prompt_targets, project_targets) =
        collect_live_patrol_targets(&cfg, &projects);

    let enabled_prompt_docs = enabled_gortex_prompt_doc_set(&cfg);
    let mut lock = PATROL_SNAPSHOTS.lock().unwrap_or_else(|e| e.into_inner());
    let snaps = lock.get_or_insert_with(McpPatrolSnapshots::default);
    let outcome = reconcile_mcp_patrol_at_paths_with_prompt_docs(
        &exe_str,
        &install_root,
        &project_targets,
        &global_mcp_targets,
        &global_prompt_targets,
        snaps,
        Some(&enabled_prompt_docs),
    );
    drop(lock);

    if (outcome.healed_global > 0 || outcome.healed_projects > 0) && !outcome.warnings.is_empty() {
        for w in &outcome.warnings {
            warn!("[Gortex Patrol] {}", w);
        }
    } else if outcome.healed_global > 0 || outcome.healed_projects > 0 {
        info!(
            "[Gortex Patrol] 已自动补齐缺失配置（全局 {} 项，项目 {} 项）。",
            outcome.healed_global, outcome.healed_projects
        );
    }

    if outcome.watch_changed && !is_reconcile_paused() {
        reload_gortex_daemon_async();
    }

    outcome
}

pub fn reconcile_gortex_workspaces(default_workspace: &str) -> Result<(), String> {
    if is_reconcile_paused() {
        return Ok(());
    }
    let _reconcile_guard = RECONCILE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    if is_reconcile_paused() {
        return Ok(());
    }

    let install_root = GortexService::get_install_dir();
    if !install_root.join("bin").join("gortex.exe").is_file() {
        return Ok(());
    }

    let config_path = install_root.join("config").join("gortex").join("config.yaml");
    let projects = GortexService::get_tracked_projects();

    let config_changed = ensure_gortex_global_config_workspaces_at_path(
        &config_path,
        default_workspace,
        &projects,
        false,
    )?;

    let registry_path = GortexService::get_project_registry_path();
    refresh_watch_enforcer_snapshots(&config_path, &registry_path);

    if config_changed && !is_reconcile_paused() {
        reload_gortex_daemon_async();
    }

    Ok(())
}

static LAST_CODEX_CONFIG_MOD: Mutex<Option<(SystemTime, u64)>> = Mutex::new(None);
static LAST_OMP_CONFIG_MOD: Mutex<Option<(SystemTime, u64)>> = Mutex::new(None);
static LAST_OMP_CONFIG_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

fn reconcile_global_limits_at_path(
    path: &Path,
    snapshot: &Mutex<Option<(SystemTime, u64)>>,
    label: &str,
    ensure_fn: fn(&Path) -> Result<bool, String>,
) -> Result<bool, String> {
    let meta = match fs::metadata(path) {
        Ok(m) if m.is_file() => m,
        Ok(_) => {
            *snapshot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Ok(false);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            *snapshot.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Ok(false);
        }
        Err(e) => {
            return Err(format!(
                "Failed to stat {} config {}: {}",
                label,
                path.display(),
                e
            ));
        }
    };

    let current_mtime = meta.modified().ok();
    let current_len = meta.len();

    if let Some(mtime) = current_mtime {
        let guard = snapshot.lock().unwrap_or_else(|e| e.into_inner());
        if *guard == Some((mtime, current_len)) {
            return Ok(false);
        }
    }

    let changed = ensure_fn(path)?;

    if let Ok(after_meta) = fs::metadata(path) {
        if let Ok(after_mtime) = after_meta.modified() {
            *snapshot.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((after_mtime, after_meta.len()));
        }
    }

    Ok(changed)
}

/// Low-overhead check and enforcement for Codex global config limits (`config.toml`).
/// Short-circuits on unchanged `(mtime, len)` or absent file with zero file reads/writes.
pub fn reconcile_codex_global_limits_at_path(
    path: &Path,
    snapshot: &Mutex<Option<(SystemTime, u64)>>,
) -> Result<bool, String> {
    reconcile_global_limits_at_path(path, snapshot, "Codex", ensure_codex_global_limits_at_path)
}

pub fn reconcile_codex_global_limits() -> Result<bool, String> {
    let Some(path) = gortex_config_path("codex") else {
        return Ok(false);
    };
    reconcile_codex_global_limits_at_path(&path, &LAST_CODEX_CONFIG_MOD)
}

/// Low-overhead check and enforcement for `omp` global config limits (`config.yml` / `config.yaml`).
/// Short-circuits on unchanged `(mtime, len)` or absent file with zero file reads/writes.
pub fn reconcile_omp_global_limits_at_path(
    path: &Path,
    snapshot: &Mutex<Option<(SystemTime, u64)>>,
) -> Result<bool, String> {
    reconcile_global_limits_at_path(path, snapshot, "OMP", ensure_omp_global_limits_at_path)
}

pub fn reconcile_omp_global_limits() -> Result<bool, String> {
    let path = gortex_omp_watch_config_path();
    let path_changed = {
        let mut prev_path = LAST_OMP_CONFIG_PATH
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if prev_path.as_ref() != Some(&path) {
            *prev_path = Some(path.clone());
            true
        } else {
            false
        }
    };
    if path_changed {
        *LAST_OMP_CONFIG_MOD
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }
    reconcile_omp_global_limits_at_path(&path, &LAST_OMP_CONFIG_MOD)
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ManagedDbReconcilePlan {
    pub completed_tracking: Vec<String>,
    pub degraded_tracking: Vec<String>,
    pub expired_tracking: Vec<String>,
    pub failed_tracking: Vec<(String, String)>,
    pub newly_discovered_projects: Vec<String>,
}

pub struct ManagedDbReconcileInput<'a> {
    pub tracked_projects: &'a [String],
    pub store_repos: &'a [GortexStoreRepoEntry],
    pub store_available: bool,
    pub daemon_projs: &'a [GortexProjectInfo],
    pub families: &'a [GortexRepoFamily],
    pub config_paths: &'a [String],
    pub pending_tasks: &'a [GortexPendingTask],
    pub suppressed_paths: &'a [String],
    pub daemon_alive: bool,
    pub daemon_starting: bool,
    pub trigger_active: bool,
    pub miss_counts: &'a HashMap<String, u8>,
    pub miss_threshold: u8,
}

fn is_checkout_settling_or_busy(candidate: &str, families: &[GortexRepoFamily]) -> bool {
    families
        .iter()
        .flat_map(|f| f.checkouts.iter())
        .find(|c| paths_refer_same(&c.root_path, candidate))
        .map(|c| {
            c.coordinator_live
                || c.removal.running
                || (!c.state.is_empty() && c.state != "checkout_ready")
        })
        .unwrap_or(false)
}

fn is_repo_confirmed_indexed_and_ready(
    candidate: &str,
    input: &ManagedDbReconcileInput<'_>,
) -> bool {
    if is_checkout_settling_or_busy(candidate, input.families) {
        return false;
    }

    let daemon_entry = input
        .daemon_projs
        .iter()
        .find(|p| paths_refer_same(&p.path, candidate));
    let store_entry = input
        .store_repos
        .iter()
        .find(|r| paths_refer_same(&r.path, candidate));

    if input.daemon_alive {
        if let Some(dp) = daemon_entry {
            if dp.rebuilding || !matches!(dp.status.as_str(), "ready" | "empty") {
                return false;
            }
            if dp.status == "empty" {
                return true;
            }
            if input.store_available {
                return store_entry.map(|se| se.indexed).unwrap_or(false);
            }
            return true;
        }
        return false;
    }

    store_entry.map(|se| se.indexed).unwrap_or(false)
}

pub fn evaluate_managed_db_reconciliation<F>(
    input: &ManagedDbReconcileInput<'_>,
    dir_exists: F,
) -> ManagedDbReconcilePlan
where
    F: Fn(&str) -> bool,
{
    let mut plan = ManagedDbReconcilePlan::default();

    // 1. 判定所有处于 tracking 中的任务是否已入库建图完成；仅在 daemon 稳定就绪且连续巡检彻底不可见时清理无效幽灵任务
    for task in input.pending_tasks {
        if task.action != "tracking" {
            continue;
        }
        if is_repo_confirmed_indexed_and_ready(&task.path, input) {
            plan.completed_tracking.push(task.path.clone());
            continue;
        }
        if input.daemon_alive && !input.daemon_starting && !input.trigger_active {
            if let Some(dp) = input
                .daemon_projs
                .iter()
                .find(|p| paths_refer_same(&p.path, &task.path))
            {
                if matches!(dp.status.as_str(), "failed" | "collision") {
                    plan.failed_tracking
                        .push((task.path.clone(), dp.status.clone()));
                    continue;
                }
                if dp.status == "degraded"
                    && !dp.rebuilding
                    && !is_checkout_settling_or_busy(&task.path, input.families)
                {
                    plan.degraded_tracking.push(task.path.clone());
                    continue;
                }
            }
        }
        let seen_anywhere = path_list_contains(input.config_paths, &task.path)
            || input
                .daemon_projs
                .iter()
                .any(|p| paths_refer_same(&p.path, &task.path))
            || input
                .store_repos
                .iter()
                .any(|r| paths_refer_same(&r.path, &task.path));
        let miss_count = input
            .miss_counts
            .iter()
            .find(|(k, _)| paths_refer_same(k, &task.path))
            .map(|(_, v)| *v)
            .unwrap_or(0);
        let threshold = input.miss_threshold.max(1);
        if !seen_anywhere
            && input.daemon_alive
            && !input.daemon_starting
            && !input.trigger_active
            && input.store_available
            && miss_count >= threshold
        {
            plan.expired_tracking.push(task.path.clone());
        }
    }

    // 2. 从受管数据库与受管 daemon 发现尚未被本地记录吸纳的新 track 项目
    let mut candidates: Vec<String> = Vec::new();
    for r in input.store_repos {
        let clean = clean_path_str(&r.path);
        if !clean.is_empty() && !path_list_contains(&candidates, &clean) {
            candidates.push(clean);
        }
    }
    for p in input.daemon_projs {
        let clean = clean_path_str(&p.path);
        if !clean.is_empty() && !path_list_contains(&candidates, &clean) {
            candidates.push(clean);
        }
    }

    for cand in candidates {
        if !dir_exists(&cand) {
            continue;
        }
        if path_list_contains(input.tracked_projects, &cand)
            || path_list_contains(input.suppressed_paths, &cand)
            || input
                .pending_tasks
                .iter()
                .any(|t| paths_refer_same(&t.path, &cand))
            || path_list_contains(&plan.completed_tracking, &cand)
        {
            continue;
        }
        if is_repo_confirmed_indexed_and_ready(&cand, input) {
            plan.newly_discovered_projects.push(cand);
        }
    }

    plan
}

pub fn find_stalled_unloaded_tracking_tasks(
    pending_tasks: &[GortexPendingTask],
    daemon_projs: &[GortexProjectInfo],
    daemon_alive: bool,
    daemon_starting: bool,
    trigger_active: bool,
    unloaded_counts: &HashMap<String, u8>,
    stall_threshold: u8,
) -> Vec<String> {
    if !daemon_alive || daemon_starting || trigger_active {
        return Vec::new();
    }
    let threshold = stall_threshold.max(1);
    let mut stalled = Vec::new();
    for task in pending_tasks {
        if task.action != "tracking" {
            continue;
        }
        let still_unloaded = daemon_projs
            .iter()
            .any(|dp| paths_refer_same(&dp.path, &task.path) && dp.status == "unindexed");
        if !still_unloaded {
            continue;
        }
        let count = unloaded_counts
            .iter()
            .find(|(k, _)| paths_refer_same(k, &task.path))
            .map(|(_, v)| *v)
            .unwrap_or(0);
        if count >= threshold {
            stalled.push(task.path.clone());
        }
    }
    stalled
}

pub(super) struct ReconcileFollowupInput<'a> {
    pub daemon_alive: bool,
    pub daemon_starting: bool,
    pub trigger_active: bool,
    pub store_err_is_protocol: bool,
    pub daemon_projs: &'a [GortexProjectInfo],
    pub config_paths: &'a [String],
    pub families: &'a [GortexRepoFamily],
    pub updated_tracked: &'a [String],
    pub pending_tasks: &'a [GortexPendingTask],
    pub suppressed_paths: &'a [String],
    pub changed_or_reloaded: bool,
}

pub(super) fn evaluate_reconcile_followup_with_tracker<F>(
    tracker: &mut FollowupSteadyTracker,
    input: &ReconcileFollowupInput<'_>,
    dir_exists: F,
) -> bool
where
    F: Fn(&str) -> bool,
{
    let daemon_alive = input.daemon_alive;
    let daemon_starting = input.daemon_starting;
    let trigger_active = input.trigger_active;
    let store_err_is_protocol = input.store_err_is_protocol;
    let daemon_projs = input.daemon_projs;
    let config_paths = input.config_paths;
    let families = input.families;
    let updated_tracked = input.updated_tracked;
    let pending_tasks = input.pending_tasks;
    let suppressed_paths = input.suppressed_paths;
    let changed_or_reloaded = input.changed_or_reloaded;
    if !daemon_alive {
        tracker.last_diff_keys.clear();
        tracker.steady_ticks = 0;
        tracker.settled_paths.clear();
        return daemon_starting && (!pending_tasks.is_empty() || trigger_active);
    }

    let mut hard_active = daemon_starting
        || trigger_active
        || !pending_tasks.is_empty()
        || changed_or_reloaded
        || daemon_projs.iter().any(|p| p.status == "indexing")
        || families.iter().any(|f| {
            f.checkouts
                .iter()
                .any(|c| c.coordinator_live && !path_list_contains(suppressed_paths, &c.root_path))
        });

    let mut diff_keys: Vec<String> = Vec::new();
    for cp in config_paths {
        let clean = clean_path_str(cp);
        if !clean.is_empty()
            && !path_list_contains(suppressed_paths, &clean)
            && !daemon_projs
                .iter()
                .any(|dp| paths_refer_same(&dp.path, &clean))
            && !path_list_contains(&diff_keys, &clean)
        {
            diff_keys.push(clean);
        }
    }
    for dp in daemon_projs {
        let clean = clean_path_str(&dp.path);
        if !clean.is_empty()
            && !path_list_contains(suppressed_paths, &clean)
            && dir_exists(&clean)
            && matches!(dp.status.as_str(), "ready" | "empty")
            && !path_list_contains(updated_tracked, &clean)
            && !path_list_contains(&diff_keys, &clean)
        {
            diff_keys.push(clean);
        }
    }
    diff_keys.sort_by_key(|k| k.to_ascii_lowercase());

    if diff_keys.is_empty() {
        tracker.last_diff_keys.clear();
        tracker.steady_ticks = 0;
        tracker.settled_paths.clear();
        return hard_active;
    }

    if store_err_is_protocol && !hard_active {
        tracker.last_diff_keys = diff_keys.clone();
        tracker.steady_ticks = FOLLOWUP_STEADY_DIFF_MAX_TICKS;
        tracker.settled_paths = diff_keys;
        return false;
    }

    if tracker.last_diff_keys.len() == diff_keys.len()
        && tracker
            .last_diff_keys
            .iter()
            .zip(diff_keys.iter())
            .all(|(a, b)| paths_refer_same(a, b))
    {
        tracker.steady_ticks = tracker.steady_ticks.saturating_add(1);
    } else {
        tracker.last_diff_keys = diff_keys.clone();
        tracker.steady_ticks = 1;
        tracker.settled_paths.clear();
    }

    if tracker.steady_ticks >= FOLLOWUP_STEADY_DIFF_MAX_TICKS {
        tracker.settled_paths = diff_keys;
    } else {
        tracker.settled_paths.clear();
        hard_active = true;
    }

    hard_active
}

pub async fn reconcile_tracks_once() -> bool {
    if is_reconcile_paused() {
        return false;
    }
    let guard = track_reconcile_lock().lock().await;
    if is_reconcile_paused() {
        return false;
    }

    let Some(exe) = GortexService::get_managed_executable_path() else {
        return false;
    };
    let install_root = GortexService::get_install_dir();
    let store_sqlite = install_root.join("data").join("gortex").join("store").join("store.sqlite");
    let config_path = install_root.join("config").join("gortex").join("config.yaml");
    let pending_tasks = GortexService::get_pending_tasks();
    let (daemon_proc_running, daemon_proc_starting, _, _) = GortexService::get_daemon_detailed_status();

    if pending_tasks.is_empty() && !store_sqlite.is_file() && !daemon_proc_running && !daemon_proc_starting {
        GortexService::set_reconcile_followup_needed(false);
        clear_settled_steady_diffs();
        if let Ok(mut lock) = LAST_STORE_DB_MOD.lock() {
            *lock = Some(store_db_stat_sig(&install_root));
        }
        return false;
    }

    let exe_clone = exe.clone();
    let install_clone = install_root.clone();
    let config_clone = config_path.clone();
    let store_clone = store_sqlite.clone();

    let probe_res = tokio::task::spawn_blocking(move || {
        // daemon 正处于 opening_store / migrating / starting 且 socket 尚未监听时，严禁触发 CLI 与 store.sqlite 直连，避免加剧锁竞争
        if daemon_proc_starting && GortexService::query_daemon_probe_fast(&install_clone).is_none() {
            GortexService::set_reconcile_followup_needed(true);
            return (false, false, false, Vec::new());
        }

        let exe_str = exe_clone.to_string_lossy().to_string();
        GortexService::clear_tracked_status_cache();
        let (daemon_projs, _, daemon_alive, _) = GortexService::query_daemon_tracked_details(&exe_str);
        let backend_arg = if !daemon_alive && store_clone.is_file() {
            Some(store_clone.as_path())
        } else {
            None
        };
        let (store_repos, store_available, store_err_is_protocol, store_err_msg) =
            if store_clone.is_file() || daemon_alive {
                match GortexService::query_gortex_store_repos_classified(&exe_clone, backend_arg) {
                    Ok(rows) => (rows, true, false, None),
                    Err(StoreQueryError::Protocol(msg)) => (Vec::new(), false, true, Some(msg)),
                    Err(StoreQueryError::Transient(msg)) => (Vec::new(), false, false, Some(msg)),
                }
            } else {
                (Vec::new(), false, false, None)
            };
        let families = if daemon_alive {
            GortexService::query_gortex_repo_families(&exe_clone).unwrap_or_default()
        } else {
            Vec::new()
        };
        let config_paths = read_gortex_config_repo_paths(&config_clone);
        let tracked = GortexService::get_tracked_projects();
        let suppressed = GortexService::active_untrack_suppress_keys();
        let trigger_active = GortexService::is_effective_track_trigger_active(
            daemon_alive,
            daemon_proc_starting,
            &config_paths,
            &daemon_projs,
            &store_repos,
        );

        let miss_counts = {
            let mut counts = pending_track_miss_counts()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            counts.retain(|k, _| {
                pending_tasks
                    .iter()
                    .any(|t| t.action == "tracking" && paths_refer_same(&t.path, k))
            });
            for task in &pending_tasks {
                if task.action != "tracking" {
                    continue;
                }
                let key = clean_path_str(&task.path).to_ascii_lowercase();
                let seen_anywhere = path_list_contains(&config_paths, &task.path)
                    || daemon_projs
                        .iter()
                        .any(|p| paths_refer_same(&p.path, &task.path))
                    || store_repos
                        .iter()
                        .any(|r| paths_refer_same(&r.path, &task.path));
                if seen_anywhere {
                    counts.insert(key, 0);
                } else if daemon_alive && !daemon_proc_starting && store_available && !trigger_active {
                    let entry = counts.entry(key).or_insert(0);
                    *entry = entry.saturating_add(1);
                }
            }
            counts.clone()
        };

        let unloaded_counts = {
            let mut counts = pending_unloaded_track_counts()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            counts.retain(|k, _| {
                pending_tasks
                    .iter()
                    .any(|t| t.action == "tracking" && paths_refer_same(&t.path, k))
            });
            for task in &pending_tasks {
                if task.action != "tracking" {
                    continue;
                }
                let key = clean_path_str(&task.path).to_ascii_lowercase();
                let still_unloaded = daemon_alive
                    && !daemon_proc_starting
                    && !trigger_active
                    && daemon_projs
                        .iter()
                        .any(|p| paths_refer_same(&p.path, &task.path) && p.status == "unindexed");
                if still_unloaded {
                    let entry = counts.entry(key).or_insert(0);
                    *entry = entry.saturating_add(1);
                } else {
                    counts.insert(key, 0);
                }
            }
            counts.clone()
        };

        let stalled_unloaded = find_stalled_unloaded_tracking_tasks(
            &pending_tasks,
            &daemon_projs,
            daemon_alive,
            daemon_proc_starting,
            trigger_active,
            &unloaded_counts,
            PENDING_TRACK_UNLOADED_STALL_THRESHOLD,
        );

        let reconcile_input = ManagedDbReconcileInput {
            tracked_projects: &tracked,
            store_repos: &store_repos,
            store_available,
            daemon_projs: &daemon_projs,
            families: &families,
            config_paths: &config_paths,
            pending_tasks: &pending_tasks,
            suppressed_paths: &suppressed,
            daemon_alive,
            daemon_starting: daemon_proc_starting,
            trigger_active,
            miss_counts: &miss_counts,
            miss_threshold: PENDING_TRACK_GHOST_MISS_THRESHOLD,
        };
        let plan = evaluate_managed_db_reconciliation(&reconcile_input, |p| Path::new(p).is_dir());

        let cfg_snapshot = GortexService::read_app_config();
        let master_enabled = cfg_snapshot.is_gortex_mcp_enabled();
        let mut changed_ui = false;
        let mut updated_tracked = tracked;
        let mut need_save = false;
        let mut new_project_defaults: Vec<(String, bool)> = Vec::new();
        let mut to_provision: Vec<String> = Vec::new();
        let mut need_reload = false;

        for p in plan
            .completed_tracking
            .iter()
            .chain(plan.degraded_tracking.iter())
            .chain(plan.newly_discovered_projects.iter())
        {
            let clean = if Path::new(p).is_dir() {
                canonicalize_clean(Path::new(p))
                    .map(|c| clean_path_str(&c.to_string_lossy()))
                    .unwrap_or_else(|_| clean_path_str(p))
            } else {
                clean_path_str(p)
            };
            if clean.is_empty() || GortexService::is_untrack_suppressed(&clean) {
                continue;
            }
            if !path_list_contains(&updated_tracked, &clean) {
                updated_tracked.push(clean.clone());
                need_save = true;
            }
            if let Ok(true) = upsert_project_in_gortex_config(&config_clone, "default", &clean) {
                need_reload = true;
            }
            let proj_enabled = if cfg_snapshot.has_project_mcp_switch_entry(&clean) {
                cfg_snapshot.is_project_mcp_enabled(&clean)
            } else {
                new_project_defaults.push((clean.clone(), master_enabled));
                master_enabled
            };
            if proj_enabled {
                to_provision.push(clean);
            }
        }

        if need_save {
            if let Err(e) = GortexService::save_tracked_projects(&updated_tracked) {
                warn!("[Gortex Reconcile] 写入 gortex_tracked_projects 失败: {}", e);
            } else {
                changed_ui = true;
            }
        }

        if !new_project_defaults.is_empty() {
            if let Err(e) = GortexService::ensure_project_mcp_defaults(&new_project_defaults) {
                warn!("[Gortex Reconcile] 写入默认项目级 MCP 开关失败: {}", e);
            } else {
                need_save = true;
                changed_ui = true;
            }
        }

        if !to_provision.is_empty() {
            let mut warns = Vec::new();
            for proj in &to_provision {
                if GortexService::provision_project_gortex_artifacts(
                    proj,
                    &exe_str,
                    &install_clone,
                    true,
                    &mut warns,
                ) {
                    need_reload = true;
                }
                warm_project_patrol_snapshots(proj);
            }
            for w in warns {
                warn!("[Gortex Reconcile] 自动部署项目产物警告: {}", w);
            }
            changed_ui = true;
        }

        if !plan.completed_tracking.is_empty()
            || !plan.degraded_tracking.is_empty()
            || !plan.expired_tracking.is_empty()
            || !plan.failed_tracking.is_empty()
            || !stalled_unloaded.is_empty()
        {
            let mut miss_lock = pending_track_miss_counts()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut unloaded_lock = pending_unloaded_track_counts()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for p in plan
                .completed_tracking
                .iter()
                .chain(plan.degraded_tracking.iter())
                .chain(plan.expired_tracking.iter())
                .chain(plan.failed_tracking.iter().map(|(p, _)| p))
                .chain(stalled_unloaded.iter())
            {
                miss_lock.retain(|k, _| !paths_refer_same(k, p));
                unloaded_lock.retain(|k, _| !paths_refer_same(k, p));
            }
        }

        if !plan.completed_tracking.is_empty() {
            for p in &plan.completed_tracking {
                GortexService::remove_pending_task(p, Some("tracking"));
                changed_ui = true;
                info!("[Gortex Track] 巡检确认 track 建图入库完成: {}", p);
            }
            if plan.degraded_tracking.is_empty() {
                if let Some(notice) = GortexService::format_track_completed_notice(
                    &plan.completed_tracking,
                    &plan.failed_tracking,
                    &plan.expired_tracking,
                    &stalled_unloaded,
                ) {
                    GortexService::set_task_notice(Some(notice));
                }
            }
        }
        for p in &plan.newly_discovered_projects {
            changed_ui = true;
            info!("[Gortex DB Adopt] 发现受管数据库新 track 项目并纳入管理: {}", p);
        }
        for p in &plan.expired_tracking {
            GortexService::cancel_tracking_trigger_if_matching(p);
            GortexService::remove_pending_task(p, Some("tracking"));
            GortexService::set_task_notice(Some(format!(
                "Gortex daemon 已就绪但连续巡检未在配置或数据库中发现该项目记录，已清理无效 track 任务: {}",
                p
            )));
            changed_ui = true;
        }
        for (p, status) in &plan.failed_tracking {
            GortexService::cancel_tracking_trigger_if_matching(p);
            GortexService::remove_pending_task(p, Some("tracking"));
            let notice = if status == "collision" {
                format!("Gortex 仓库前缀冲突，无法完成 track: {}", p)
            } else {
                format!("Gortex daemon 建图失败，已终止等待: {}", p)
            };
            GortexService::set_task_notice(Some(notice));
            changed_ui = true;
        }
        for p in &stalled_unloaded {
            GortexService::remove_pending_task(p, Some("tracking"));
            GortexService::set_task_notice(Some(format!(
                "Gortex daemon 仍将该仓库保持为未索引（unloaded）状态（{}），可能处于多仓 WAL 竞争退避；可重置并重启 daemon 或检查 run/daemon.log 后再点击“重新建图”。",
                p
            )));
            changed_ui = true;
        }
        for p in &plan.degraded_tracking {
            GortexService::cancel_tracking_trigger_if_matching(p);
            GortexService::remove_pending_task(p, Some("tracking"));
            let detail = daemon_projs
                .iter()
                .find(|dp| paths_refer_same(&dp.path, p))
                .map(|dp| {
                    GortexService::format_degraded_reason_detail(
                        dp.failed_files,
                        &dp.index_health_error,
                    )
                })
                .unwrap_or_default();
            let notice = if detail.is_empty() {
                format!("Gortex 建图已完成（状态：已降级，可点击“验证 doctor/status”查看详情）: {}", p)
            } else {
                format!("Gortex 建图已完成（状态：已降级，{}）: {}", detail, p)
            };
            GortexService::set_task_notice(Some(notice));
            changed_ui = true;
            info!("[Gortex Track] 巡检确认 track 收口为已降级: {}", p);
        }

        let has_untracking_work = pending_tasks.iter().any(|t| t.action == "untracking")
            || GortexService::has_active_untrack_workflows();
        let untrack_dispatches = if has_untracking_work {
            let any_alive = if daemon_alive || daemon_proc_starting {
                true
            } else {
                GortexService::is_any_daemon_process_alive()
            };
            let snapshot = UntrackPatrolSnapshot {
                daemon_projs: &daemon_projs,
                config_paths: &config_paths,
                store_repos: &store_repos,
                store_available,
                store_err_is_protocol,
                store_err_msg: store_err_msg.as_deref(),
                daemon_alive,
                daemon_starting: daemon_proc_starting,
                any_process_alive: any_alive,
            };
            GortexService::advance_untrack_workflows_in_patrol(&pending_tasks, &snapshot)
        } else {
            Vec::new()
        };

        let changed_or_reloaded = !plan.completed_tracking.is_empty()
            || !plan.newly_discovered_projects.is_empty()
            || need_reload;
        let still_needs_followup = {
            let mut tracker = followup_steady_tracker()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let followup_input = ReconcileFollowupInput {
                daemon_alive,
                daemon_starting: daemon_proc_starting,
                trigger_active,
                store_err_is_protocol,
                daemon_projs: &daemon_projs,
                config_paths: &config_paths,
                families: &families,
                updated_tracked: &updated_tracked,
                pending_tasks: &pending_tasks,
                suppressed_paths: &suppressed,
                changed_or_reloaded,
            };
            evaluate_reconcile_followup_with_tracker(
                &mut tracker,
                &followup_input,
                |p| Path::new(p).is_dir(),
            )
        };
        GortexService::set_reconcile_followup_needed(still_needs_followup);

        refresh_watch_enforcer_snapshots(&config_clone, &GortexService::get_project_registry_path());
        if let Ok(mut lock) = LAST_STORE_DB_MOD.lock() {
            *lock = Some(store_db_stat_sig(&install_clone));
        }

        (changed_ui, need_save, need_reload, untrack_dispatches)
    })
    .await;

    drop(guard);

    if let Ok((mut changed_ui, need_save, need_reload, untrack_dispatches)) = probe_res {
        for dispatch in untrack_dispatches {
            match dispatch {
                UntrackPatrolDispatch::StartPurge {
                    clean_path,
                    started_for_cleanup,
                } => {
                    tokio::spawn(async move {
                        GortexService::execute_untrack_purge_command(
                            &clean_path,
                            started_for_cleanup,
                        )
                        .await;
                    });
                }
                UntrackPatrolDispatch::RetryStoreForget {
                    clean_path,
                    forget_target,
                } => {
                    tokio::spawn(async move {
                        GortexService::retry_untrack_store_forget(&clean_path, &forget_target)
                            .await;
                    });
                }
                UntrackPatrolDispatch::FinalizeSuccess {
                    clean_path,
                    target_keys,
                    started_for_cleanup,
                } => {
                    GortexService::finalize_untrack_project_success(
                        &clean_path,
                        &target_keys,
                        started_for_cleanup,
                    )
                    .await;
                    changed_ui = true;
                }
                UntrackPatrolDispatch::Fail {
                    clean_path,
                    error,
                    started_for_cleanup,
                } => {
                    GortexService::finish_untrack_project_failed(
                        &clean_path,
                        &error,
                        started_for_cleanup,
                    )
                    .await;
                    changed_ui = true;
                }
            }
        }

        if need_save {
            GortexService::sync_app_config_handle_from_disk().await;
        }
        if need_reload {
            reload_gortex_daemon_async();
        }
        if changed_ui {
            GortexService::clear_tracked_status_cache();
            GortexService::broadcast_status_update_async();
            return true;
        }
    }
    false
}

pub fn start_gortex_watch_enforcer() {
    // 0. 启动时执行一次旧版 Hook 与废弃单文件提示词兼容清理
    let install_root = GortexService::get_install_dir();
    let logs = crate::tools::gortex::legacy_hook_cleaner::clean_all_legacy_gortex_hooks(&install_root);
    for log in logs {
        info!("[Gortex Legacy Hook Cleaner] {}", log);
    }
    crate::tools::gortex::integrations::cleanup_legacy_global_prompts(&install_root);

    // 1. 启动时执行一次工作区配置对齐 + Codex 全局参数检查 + 若总开关=1 则执行初始 MCP 巡检
    if let Err(e) = reconcile_gortex_workspaces("default") {
        warn!("Gortex 工作区初始协调失败: {}", e);
    }

    match reconcile_codex_global_limits() {
        Ok(true) => info!("Codex 全局配置文件启动检测：已补充或更新大小限制为 220 KiB。"),
        Ok(false) => {}
        Err(e) => warn!("Codex 全局配置文件启动检测失败: {}", e),
    }

    match reconcile_omp_global_limits() {
        Ok(true) => {
            info!("OMP 全局配置文件启动检测：已补充或更新输出上限 (outputMaxColumns=225280/0, artifactSpillThreshold=220 KB)。");
        }
        Ok(false) => {}
        Err(e) => warn!("OMP 全局配置文件启动检测失败: {}", e),
    }

    if GortexService::has_any_patrol_target() {
        let _ = reconcile_mcp_patrol_once();
        info!("已启动按项独立配置的 Gortex 平台与项目级 MCP 低耗能巡检。");
    } else {
        clear_mcp_patrol_snapshots();
        info!("暂无开启的 Gortex 平台或项目级 MCP 开关，已跳过巡检（仅保留 Codex / OMP 参数监测）。");
    }

    let _ = GortexService::get_user_path_status(true);

    // 2. 统一低耗能后台巡检循环（启动/有进行中任务时 600ms 轻量高频探针巡检，无壁钟上限；空闲时 5s 基于 stat 零开销休眠）
    tokio::spawn(async {
        let _ = reconcile_tracks_once().await;
        let mut last_full_reconcile = Instant::now();
        let mut last_slow_housekeeping = Instant::now();
        let mut last_user_path_patrol = Instant::now();
        let mut last_probe_sig: Option<Vec<(String, String)>> = None;
        let mut last_startup_phase: Option<String> = None;

        loop {
            let (_, daemon_starting, _, cur_phase) = GortexService::get_daemon_detailed_status();
            let active_work = daemon_starting
                || GortexService::has_pending_tasks()
                || GortexService::needs_reconcile_followup();
            let tick_dur = if active_work {
                Duration::from_millis(600)
            } else {
                Duration::from_secs(5)
            };
            tokio::time::sleep(tick_dur).await;
            if is_reconcile_paused() {
                continue;
            }

            let run_housekeeping =
                !active_work || last_slow_housekeeping.elapsed() >= Duration::from_secs(5);
            if run_housekeeping {
                last_slow_housekeeping = Instant::now();

                // (a) 独立巡检 Codex 与 OMP 全局输出限额参数（不受 MCP 开关影响）
                match reconcile_codex_global_limits() {
                    Ok(true) => info!("Codex 全局配置文件大小限制已自动恢复或补齐 (220 KiB)。"),
                    Ok(false) => {}
                    Err(e) => warn!("Codex 全局配置文件监测修复失败: {}", e),
                }

                match reconcile_omp_global_limits() {
                    Ok(true) => {
                        info!("OMP 全局配置文件输出上限已自动恢复或补齐 (outputMaxColumns=225280/0, artifactSpillThreshold=220 KB)。");
                    }
                    Ok(false) => {}
                    Err(e) => warn!("OMP 全局配置文件监测修复失败: {}", e),
                }
            }

            // (b) 仅当 config.yaml / projects.json / Gortex config.yaml 文件元数据变更时才协调工作区映射
            let install_root = GortexService::get_install_dir();
            let config_path = install_root.join("config").join("gortex").join("config.yaml");
            let registry_path = GortexService::get_project_registry_path();
            let app_cfg_path = GortexService::app_config_path();

            let mut need_workspace_sync = false;
            let mut config_changed_externally = false;

            if let Some(sig) = file_stat_sig(&config_path) {
                let lock = LAST_CONFIG_MOD.lock().unwrap_or_else(|e| e.into_inner());
                if *lock != Some(sig) {
                    need_workspace_sync = true;
                    config_changed_externally = true;
                }
            }
            if !need_workspace_sync {
                if let Some(sig) = file_stat_sig(&registry_path) {
                    let lock = LAST_PROJECTS_MOD.lock().unwrap_or_else(|e| e.into_inner());
                    if *lock != Some(sig) {
                        need_workspace_sync = true;
                    }
                }
            }
            if let Some(sig) = file_stat_sig(&app_cfg_path) {
                let changed = {
                    let lock = LAST_APP_CONFIG_MOD.lock().unwrap_or_else(|e| e.into_inner());
                    *lock != Some(sig)
                };
                if changed {
                    GortexService::reload_app_config_cache_from_disk();
                    if let Ok(mut lock) = LAST_APP_CONFIG_MOD.lock() {
                        *lock = Some(sig);
                    }
                    need_workspace_sync = true;
                }
            }

            if config_changed_externally {
                GortexService::clear_tracked_status_cache();
            }
            if need_workspace_sync {
                let _ = reconcile_gortex_workspaces("default");
            }

            // (c) 高频轻量探针感知状态跳变（AF_UNIX probe 无子进程），状态变更或达到 2s 兜底窗口时执行完整数据库对账
            let mut probe_changed = false;
            if active_work {
                if cur_phase != last_startup_phase {
                    last_startup_phase = cur_phase;
                    probe_changed = true;
                    GortexService::clear_tracked_status_cache();
                    GortexService::broadcast_status_update_async();
                }
                let root_clone = install_root.clone();
                let cur_probe_sig = tokio::task::spawn_blocking(move || {
                    GortexService::query_daemon_probe_fast(&root_clone).map(|p| {
                        let mut rows: Vec<(String, String)> = p
                            .tracked_repos
                            .into_iter()
                            .map(|r| (clean_path_str(&r.path).to_ascii_lowercase(), r.state))
                            .collect();
                        rows.sort();
                        rows
                    })
                })
                .await
                .ok()
                .flatten();
                if cur_probe_sig != last_probe_sig {
                    last_probe_sig = cur_probe_sig;
                    probe_changed = true;
                }
            } else {
                last_probe_sig = None;
                last_startup_phase = cur_phase;
            }

            let cur_db_sig = store_db_stat_sig(&install_root);
            let db_changed = {
                let lock = LAST_STORE_DB_MOD.lock().unwrap_or_else(|e| e.into_inner());
                *lock != Some(cur_db_sig)
            };
            if probe_changed || db_changed || config_changed_externally {
                clear_settled_steady_diffs();
            }
            let due_periodic_reconcile =
                active_work && last_full_reconcile.elapsed() >= Duration::from_secs(2);
            if probe_changed || due_periodic_reconcile || db_changed || config_changed_externally {
                let _ = reconcile_tracks_once().await;
                last_full_reconcile = Instant::now();
            }

            // (d) 只要存在任意开启的平台或项目级开关，即按各自开关状态执行低耗能独立巡检
            if run_housekeeping {
                if GortexService::is_patrol_active_cached() {
                    let _ = reconcile_mcp_patrol_once();
                } else {
                    clear_mcp_patrol_snapshots();
                }
            }

            // (e) 每 5 分钟极简巡检一次当前项目 Gortex 目录是否存在于用户级 PATH（仅同步 UI 状态，不自动补写）
            if last_user_path_patrol.elapsed() >= GORTEX_USER_PATH_PATROL_INTERVAL {
                last_user_path_patrol = Instant::now();
                if GortexService::patrol_user_path_once() {
                    info!("用户级 PATH 巡检检测到当前项目 Gortex 目录状态变化，已同步状态。");
                    GortexService::broadcast_status_update_async();
                }
            }
        }
    });
}
