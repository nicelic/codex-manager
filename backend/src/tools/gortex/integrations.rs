use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::ownership::{
    gortex_artifact_fingerprint, gortex_json_artifact_fingerprint, gortex_mcp_entry_looks_managed,
    gortex_mcp_registration_allowed, gortex_opencode_entry_looks_managed, gortex_ownership_key,
    read_gortex_ownership, write_gortex_ownership,
};
use super::prompt_language::{
    doc_enabled_by_key, embedded_prompt_docs_for_language, enabled_prompt_doc_keys_from_config,
    is_all_prompt_doc_keys_enabled, prompt_doc_filename, prompt_doc_key_from_name,
    PromptLanguage, PROMPT_DOC_KEYS,
};
use super::types::{GortexCodexTrustInfo, GortexOwnedArtifact, GortexOwnedMCP};
use crate::common::windows::{
    canonicalize_clean, clean_path_str, get_user_profile_dir, launch_visible_powershell,
    strip_windows_verbatim_prefix,
};

pub const GORTEX_RULES_START_MARKER: &str = "<!-- code-manager:gortex:rules:start -->";
pub const GORTEX_RULES_END_MARKER: &str = "<!-- code-manager:gortex:rules:end -->";
pub const GORTEX_ARTIFACT_PROMPT: &str = "prompt:";
pub const GORTEX_ARTIFACT_HOOK: &str = "hook:";
pub const GORTEX_OPENCODE_PLUGIN_MARKER: &str = "// code-manager:gortex:opencode-plugin";
pub const GORTEX_OPENCODE_PLUGIN_BIN_KEY: &str = "{{GORTEX_BIN}}";
pub const GORTEX_OPENCODE_PLUGIN_ARGV_KEY: &str = "{{GORTEX_HOOK_ARGV}}";
pub const GORTEX_OPENCODE_PLUGIN_ENFORCE_KEY: &str = "{{GORTEX_ENFORCE}}";
pub const GORTEX_CURSOR_FRONTMATTER: &str = "---\ndescription: Gortex code intelligence - prefer graph tools over file reads\nalwaysApply: true\n---\n\n";
pub const GORTEX_REQUIRED_PROMPT_FILE: &str = "使用gortex-mcp前必读内容.md";
pub const GORTEX_DEFAULT_PROMPT_FILES: &[&str] = &[
    "使用gortex-mcp前必读内容.md",
    "search.md",
    "read.md",
    "edit.md",
    "refactor.md",
    "change.md",
    "analyze.md",
    "relations.md",
    "trace.md",
    "其他.md",
];

/// Shared by all seven platform/project prompt bodies and the bridge initialize layer.
/// Keep the Chinese and English versions semantically aligned; do not embellish or drop constraints.
pub const GORTEX_TASK_TRACKING_RULE_ZH: &str = r#"## Todo 任务拆分与进度跟进

你必须总是积极、主动地使用平台原生的 Todo（待办/任务列表）工具跟进每一项工作，禁止自行判断“任务简单/步骤少”而跳过：
1. 第一步强制调用原生工具：收到任何需要思考、分析、排查、读写、修改或交付的请求，第一步必须主动查找并调用当前平台自带的任务/计划/步骤/待办工具（名称可能为 TodoWrite、todo_write、manage_todo_list、update_plan、update_steps 等）创建列表。严禁用聊天正文清单或新建文件代替原生工具。
2. 实时跟进与核对闭环：
   - 执行前：即使看似小需求或单轮请求，也主动拆解为具体、可验证的步骤并立即建表；
   - 执行中：开始某一项前先标为进行中；每完成一项必须核对实际结果并立刻更新状态，严禁静默连做多步后再补更；新发现的问题或子任务立即补录；
   - 结束前：回复前必须逐项重新核对整个 Todo 列表；只有拿到实际证据的项才能标为完成，未完成/受阻/失败项必须保留真实状态并如实说明。
3. 拆解粒度与参数适配：不人为限制任务数量、总字数或单条字数，能拆细、能写具体就不要省；但必须遵守工具本身的参数规范（如条数上限、标题长度、状态枚举）。参数超限或报错时，必须调整格式后重试原生工具，禁止因此放弃或降级。
4. 极少数无工具环境的最后兜底（严格锁定）：仅当你已逐一核查当前完整工具列表，并在回复中明确说明“已核查可用工具，确认不存在任何 Todo/Plan/Steps/Task 类原生工具”后，才允许改用项目目录 `任务/<任务名称>.md`（UTF-8，同任务复用，完成后保留不删除）。只要存在任一原生任务工具，哪怕名称不同或有参数限制，一律严禁走此兜底。"#;

pub const GORTEX_TASK_TRACKING_RULE_EN: &str = r#"## Todo Task Breakdown and Progress Tracking

You must always actively and proactively use the platform's native Todo (to-do/task list) tool to track every piece of work; you are forbidden from deciding on your own that a "task is simple / has few steps" and skipping it:
1. Mandatory first step — call the native tool: upon receiving any request that requires thinking, analysis, troubleshooting, reading/writing, editing, or delivery, the first step must be to actively look up and call the current platform's built-in task/plan/steps/to-do tool (names may include TodoWrite, todo_write, manage_todo_list, update_plan, update_steps, etc.) to create a list. Replacing the native tool with a chat-body checklist or a newly created file is strictly forbidden.
2. Real-time tracking and verification closed loop:
   - Before execution: even for seemingly small requirements or single-turn requests, proactively break them down into concrete, verifiable steps and create the list immediately;
   - During execution: mark an item as in progress before starting it; after completing each item, verify the actual result and update its status immediately — silently doing multiple steps in a row and updating later is strictly forbidden; add newly discovered issues or subtasks immediately;
   - Before finishing: before replying, re-check the entire Todo list item by item; mark an item as completed only when backed by actual evidence, and keep incomplete/blocked/failed items in their true status and report them truthfully.
3. Granularity and parameter adaptation: do not artificially limit the number of tasks, total length, or per-item length — if it can be broken down finer and written more concretely, do not hold back; however, you must follow the tool's own parameter specification (such as item-count cap, title length, and status enum). If parameters exceed limits or return an error, adjust the format and retry the native tool; abandoning it or downgrading because of that is forbidden.
4. Last-resort fallback for rare tool-less environments (strictly locked): only after you have checked the entire current tool list one by one and explicitly stated in your reply "Checked available tools and confirmed no native Todo/Plan/Steps/Task tool exists" may you switch to the project directory `tasks/<task-name>.md` (UTF-8, reuse for the same task, keep after completion and do not delete). As long as any native task tool exists — even with a different name or parameter limits — using this fallback is strictly forbidden."#;

pub const GORTEX_OPENCODE_PLUGIN_DOC: &str = include_str!("../../../assets/gortex-opencode-plugin.js");

/// Returns the prompt documents for the configured language. The root `gortex/` files
/// remain source mothers; only the two localized directories are embedded at runtime.
/// [Filename-sync review warning] Localized filenames are mapped solely by `prompt_language.rs`.
pub fn gortex_embedded_prompt_docs() -> Vec<(String, Vec<u8>)> {
    gortex_embedded_prompt_docs_for_language(crate::tools::gortex::prompt_language::current_prompt_language())
}

pub fn gortex_embedded_prompt_docs_for_language(language: PromptLanguage) -> Vec<(String, Vec<u8>)> {
    embedded_prompt_docs_for_language(language)
        .into_iter()
        .filter_map(|(key, bytes)| prompt_doc_filename(language, &key).map(|name| (name.to_string(), bytes)))
        .collect()
}

pub fn normalize_gortex_prompt_doc_name(raw: &str) -> Option<&'static str> {
    let key = prompt_doc_key_from_name(raw)?;
    GORTEX_DEFAULT_PROMPT_FILES
        .iter()
        .copied()
        .find(|name| prompt_doc_key_from_name(name) == Some(key))
}

/// Returns the enabled stable logical IDs (`PROMPT_DOC_KEYS`) without mixing localized aliases.
pub fn enabled_gortex_prompt_doc_set(
    cfg: &crate::common::AppConfig,
) -> BTreeSet<String> {
    enabled_prompt_doc_keys_from_config(cfg)
}

pub const GORTEX_AGENTS: &[&str] = &[
    "codex",
    "claude",
    "cursor",
    "copilot",
    "opencode",
    "antigravity",
    "gemini",
];

pub fn normalize_gortex_agent(raw: &str) -> Option<&'static str> {
    let norm = raw.trim().to_ascii_lowercase();
    GORTEX_AGENTS.iter().copied().find(|&a| a == norm)
}

pub fn gortex_absolute_env_path(name: &str) -> Option<PathBuf> {
    if let Ok(val) = std::env::var(name) {
        let cleaned = clean_path_str(&val);
        if !cleaned.is_empty() {
            let p = PathBuf::from(cleaned);
            return canonicalize_clean(&p).ok().or_else(|| Some(strip_windows_verbatim_prefix(&p)));
        }
    }
    None
}

pub fn gortex_claude_config_dir() -> PathBuf {
    if let Some(dir) = gortex_absolute_env_path("CLAUDE_CONFIG_DIR") {
        return dir;
    }
    get_user_profile_dir().join(".claude")
}

pub fn gortex_copilot_config_dir() -> PathBuf {
    if let Some(dir) = gortex_absolute_env_path("COPILOT_HOME") {
        return dir;
    }
    get_user_profile_dir().join(".copilot")
}

pub fn gortex_opencode_config_dir() -> PathBuf {
    if let Some(dir) = gortex_absolute_env_path("XDG_CONFIG_HOME") {
        return dir.join("opencode");
    }
    get_user_profile_dir().join(".config").join("opencode")
}

pub fn gortex_antigravity_config_dir() -> PathBuf {
    get_user_profile_dir().join(".gemini").join("config")
}

pub fn gortex_gemini_config_dir() -> PathBuf {
    get_user_profile_dir().join(".gemini")
}

pub fn gortex_legacy_antigravity_config_path() -> PathBuf {
    get_user_profile_dir().join(".gemini").join("antigravity").join("mcp_config.json")
}

pub fn gortex_config_path(agent: &str) -> Option<PathBuf> {
    let profile = get_user_profile_dir();
    match agent {
        "codex" => Some(profile.join(".codex").join("config.toml")),
        "claude" => {
            if let Some(override_dir) = gortex_absolute_env_path("CLAUDE_CONFIG_DIR") {
                Some(override_dir.join(".claude.json"))
            } else {
                Some(profile.join(".claude.json"))
            }
        }
        "cursor" => Some(profile.join(".cursor").join("mcp.json")),
        "copilot" => Some(gortex_copilot_config_dir().join("mcp-config.json")),
        "opencode" => Some(gortex_opencode_config_dir().join("opencode.json")),
        "antigravity" => Some(gortex_antigravity_config_dir().join("mcp_config.json")),
        "gemini" => Some(gortex_gemini_config_dir().join("settings.json")),
        _ => None,
    }
}

pub fn gortex_prompt_paths(agent: &str) -> Vec<PathBuf> {
    let profile = get_user_profile_dir();
    match agent {
        "codex" => vec![profile.join(".codex").join("AGENTS.md")],
        "claude" => vec![gortex_claude_config_dir().join("CLAUDE.md")],
        "copilot" => vec![gortex_copilot_config_dir().join("copilot-instructions.md")],
        "opencode" => vec![gortex_opencode_config_dir().join("AGENTS.md")],
        "antigravity" | "gemini" => vec![profile.join(".gemini").join("GEMINI.md")],
        _ => Vec::new(),
    }
}

pub fn gortex_project_rule_paths(agent: &str, project: &str) -> Vec<PathBuf> {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    match agent {
        "codex" | "opencode" => vec![p.join("AGENTS.md")],
        "claude" => vec![p.join("CLAUDE.md")],
        "cursor" => vec![gortex_cursor_rule_path(&clean)],
        "copilot" | "vscode" => vec![p.join(".github").join("copilot-instructions.md")],
        "antigravity" | "gemini" => vec![p.join("GEMINI.md")],
        _ => Vec::new(),
    }
}

pub fn gortex_all_project_rule_files(project: &str) -> Vec<(&'static str, PathBuf)> {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    vec![
        ("codex", p.join("AGENTS.md")),
        ("claude", p.join("CLAUDE.md")),
        ("cursor", gortex_cursor_rule_path(&clean)),
        ("copilot", p.join(".github").join("copilot-instructions.md")),
        ("gemini", p.join("GEMINI.md")),
    ]
}

/// 仅包含历史上错误写入项目根目录的平台规则文件（用于清理残留，不再写入）
pub fn gortex_legacy_project_rule_files(project: &str) -> Vec<(&'static str, PathBuf)> {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    vec![
        ("codex", p.join("AGENTS.md")),
        ("claude", p.join("CLAUDE.md")),
        ("copilot", p.join(".github").join("copilot-instructions.md")),
        ("gemini", p.join("GEMINI.md")),
    ]
}

pub fn gortex_cursor_rule_path(project: &str) -> PathBuf {
    Path::new(project).join(".cursor").join("rules").join("gortex-workflow.mdc")
}

pub fn gortex_hook_path(agent: &str) -> Option<PathBuf> {
    let profile = get_user_profile_dir();
    match agent {
        "codex" => Some(profile.join(".codex").join("config.toml")),
        "claude" => Some(gortex_claude_config_dir().join("settings.local.json")),
        "copilot" => Some(gortex_copilot_config_dir().join("hooks").join("gortex.json")),
        "opencode" => Some(gortex_opencode_config_dir().join("plugin").join("gortex.js")),
        "antigravity" | "gemini" => Some(profile.join(".gemini").join("settings.json")),
        _ => None,
    }
}

pub fn gortex_command_available(name: &str) -> bool {
    if crate::common::process::is_process_running(name) {
        return true;
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return true;
            }
            #[cfg(windows)]
            {
                let with_exe = dir.join(format!("{}.exe", name));
                if with_exe.is_file() {
                    return true;
                }
                let with_cmd = dir.join(format!("{}.cmd", name));
                if with_cmd.is_file() {
                    return true;
                }
                let with_bat = dir.join(format!("{}.bat", name));
                if with_bat.is_file() {
                    return true;
                }
            }
        }
    }
    false
}

pub fn gortex_antigravity_installed() -> bool {
    if gortex_command_available("antigravity") {
        return true;
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("Programs").join("antigravity").join("Antigravity.exe");
        if p.is_file() {
            return true;
        }
    }
    if let Ok(prog) = std::env::var("ProgramFiles") {
        let p = PathBuf::from(prog).join("Antigravity").join("Antigravity.exe");
        if p.is_file() {
            return true;
        }
    }
    false
}

fn strip_jsonc_comments_and_trailing_commas(input: &str) -> String {
    let trimmed = input.strip_prefix('\u{feff}').unwrap_or(input);
    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();
    let mut no_comments = String::with_capacity(trimmed.len());
    let mut i = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < len {
        let c = chars[i];
        if in_string {
            no_comments.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }

        if c == '"' {
            in_string = true;
            no_comments.push(c);
            i += 1;
            continue;
        }

        if c == '/' && i + 1 < len && chars[i + 1] == '/' {
            i += 2;
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }

        if c == '/' && i + 1 < len && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < len && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }

        no_comments.push(c);
        i += 1;
    }

    let c2: Vec<char> = no_comments.chars().collect();
    let len2 = c2.len();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    in_string = false;
    escaped = false;

    while j < len2 {
        let c = c2[j];
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            j += 1;
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
            j += 1;
            continue;
        }

        if c == ',' {
            let mut k = j + 1;
            while k < len2 && c2[k].is_whitespace() {
                k += 1;
            }
            if k < len2 && (c2[k] == '}' || c2[k] == ']') {
                j += 1;
                continue;
            }
        }

        out.push(c);
        j += 1;
    }

    out
}

pub fn parse_jsonc_value(content: &str) -> Result<Value, String> {
    let cleaned = strip_jsonc_comments_and_trailing_commas(content);
    if cleaned.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str::<Value>(&cleaned).map_err(|e| format!("JSON/JSONC 解析失败: {}", e))
}

fn json_config_has_platform_evidence(path: &Path, server_key: &str) -> bool {
    if !path.is_file() {
        return false;
    }
    let data = match fs::read_to_string(path) {
        Ok(d) => d,
        Err(_) => return false,
    };
    let root = match parse_jsonc_value(&data) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let obj = match root.as_object() {
        Some(o) => o,
        None => return false,
    };
    if obj.is_empty() {
        return false;
    }
    for (k, v) in obj {
        if k != server_key {
            return true;
        }
        if let Some(servers) = v.as_object() {
            for (name, _) in servers {
                if name != "gortex" {
                    return true;
                }
            }
        }
    }
    false
}

fn gemini_config_has_platform_evidence(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let data = match fs::read_to_string(path) {
        Ok(d) => d,
        Err(_) => return false,
    };
    let root = match parse_jsonc_value(&data) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let obj = match root.as_object() {
        Some(o) => o,
        None => return false,
    };
    for (k, v) in obj {
        match k.as_str() {
            "hooks" => continue,
            "mcpServers" => {
                if let Some(servers) = v.as_object() {
                    for (name, _) in servers {
                        if name != "gortex" {
                            return true;
                        }
                    }
                }
            }
            _ => return true,
        }
    }
    false
}

pub fn gortex_cursor_installed() -> bool {
    if gortex_command_available("cursor") {
        return true;
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("Programs").join("cursor").join("Cursor.exe");
        if p.is_file() {
            return true;
        }
    }
    if let Ok(prog) = std::env::var("ProgramFiles") {
        let p = PathBuf::from(prog).join("Cursor").join("Cursor.exe");
        if p.is_file() {
            return true;
        }
    }
    false
}

pub fn dir_has_platform_entries(dir: &Path, ignore_names: &[&str]) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if ignore_names.iter().any(|&ign| name.eq_ignore_ascii_case(ign)) {
            continue;
        }
        return true;
    }
    false
}

fn toml_config_has_platform_evidence(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let data = match fs::read_to_string(path) {
        Ok(d) => d,
        Err(_) => return false,
    };
    let mut in_managed_section = false;
    for line in data.lines() {
        let trimmed = toml_strip_comment_outside_strings(line).trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let sec = trimmed.trim_start_matches('[').trim_end_matches(']').trim();
            if sec.starts_with("mcp_servers.gortex") || sec.starts_with("hooks.") {
                in_managed_section = true;
                continue;
            }
            return true;
        }
        if !in_managed_section {
            if let Some((k_raw, _)) = trimmed.split_once('=') {
                let key = unquote_toml_simple_key(k_raw);
                if !matches!(
                    key,
                    "tool_output_token_limit" | "project_doc_max_bytes"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

pub fn gortex_agent_config_evidence(agent: &str) -> bool {
    match agent {
        "codex" => {
            if let Some(p) = gortex_config_path(agent) {
                toml_config_has_platform_evidence(&p)
            } else {
                false
            }
        }
        "opencode" => {
            if let Some(p) = gortex_config_path(agent) {
                json_config_has_platform_evidence(&p, "mcp")
            } else {
                false
            }
        }
        "antigravity" => {
            if let Some(p) = gortex_config_path(agent) {
                json_config_has_platform_evidence(&p, "mcpServers")
                    || json_config_has_platform_evidence(&gortex_legacy_antigravity_config_path(), "mcpServers")
            } else {
                false
            }
        }
        "gemini" => {
            if let Some(p) = gortex_config_path(agent) {
                gemini_config_has_platform_evidence(&p)
            } else {
                false
            }
        }
        _ => {
            if let Some(p) = gortex_config_path(agent) {
                json_config_has_platform_evidence(&p, "mcpServers")
            } else {
                false
            }
        }
    }
}

pub fn gortex_agent_available(agent: &str) -> bool {
    let profile = get_user_profile_dir();
    match agent {
        "codex" => {
            gortex_command_available("codex")
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(&profile.join(".codex"), &["config.toml", "AGENTS.md"])
        }
        "claude" => {
            gortex_command_available("claude")
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(&gortex_claude_config_dir(), &["CLAUDE.md"])
        }
        "cursor" => {
            gortex_cursor_installed()
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(&profile.join(".cursor"), &["mcp.json"])
        }
        "copilot" => {
            gortex_command_available("copilot")
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(
                    &gortex_copilot_config_dir(),
                    &["mcp-config.json", "copilot-instructions.md"],
                )
        }
        "opencode" => {
            gortex_command_available("opencode")
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(
                    &gortex_opencode_config_dir(),
                    &["opencode.json", "AGENTS.md"],
                )
        }
        "antigravity" => {
            gortex_antigravity_installed()
                || gortex_agent_config_evidence(agent)
                || dir_has_platform_entries(
                    &profile.join(".gemini").join("antigravity"),
                    &["mcp_config.json"],
                )
        }
        "gemini" => {
            let gemini_dir = gortex_gemini_config_dir();
            gortex_command_available("gemini")
                || gortex_agent_config_evidence(agent)
                || gemini_dir.join("oauth_creds.json").is_file()
                || gemini_dir.join("google_accounts.json").is_file()
        }
        _ => false,
    }
}

pub fn gortex_detected_mcp_agents() -> BTreeMap<String, bool> {
    let mut map = BTreeMap::new();
    for agent in GORTEX_AGENTS {
        map.insert(agent.to_string(), gortex_agent_available(agent));
    }
    map
}

pub fn gortex_mcp_env(install_root: &Path) -> serde_json::Map<String, Value> {
    let clean_root = strip_windows_verbatim_prefix(install_root);
    let mut env = serde_json::Map::new();
    env.insert("XDG_CONFIG_HOME".to_string(), Value::String(clean_path_str(&clean_root.join("config").to_string_lossy())));
    env.insert("XDG_DATA_HOME".to_string(), Value::String(clean_path_str(&clean_root.join("data").to_string_lossy())));
    env.insert("XDG_CACHE_HOME".to_string(), Value::String(clean_path_str(&clean_root.join("cache").to_string_lossy())));
    env.insert("GORTEX_DAEMON_SOCKET".to_string(), Value::String(clean_path_str(&clean_root.join("run").join("daemon.sock").to_string_lossy())));
    env.insert("GORTEX_DAEMON_PIDFILE".to_string(), Value::String(clean_path_str(&clean_root.join("run").join("daemon.pid").to_string_lossy())));
    env.insert("GORTEX_DAEMON_LOGFILE".to_string(), Value::String(clean_path_str(&clean_root.join("run").join("daemon.log").to_string_lossy())));
    env.insert("GORTEX_DAEMON_STATEFILE".to_string(), Value::String(clean_path_str(&clean_root.join("run").join("daemon.state.json").to_string_lossy())));
    env.insert("GORTEX_INDEX_WORKERS".to_string(), Value::String("8".to_string()));
    env.insert("GORTEX_RECONCILE_INTERVAL".to_string(), Value::String("1h".to_string()));
    env.insert("GORTEX_DAEMON_IDLE_TIMEOUT".to_string(), Value::String("0".to_string()));
    env
}

pub fn gortex_bridge_executable(fallback: &str) -> String {
    if let Ok(override_exe) = std::env::var("CODE_MANAGER_EXECUTABLE") {
        let cleaned = clean_path_str(&override_exe);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        return clean_path_str(&exe.to_string_lossy());
    }
    clean_path_str(fallback)
}

pub fn gortex_bridge_command_args(agent: &str, executable: &str) -> (String, Vec<String>) {
    let clean_exe = clean_path_str(executable);
    let bridge_exe = gortex_bridge_executable(&clean_exe);
    let args = vec![
        "gortex-bridge".to_string(),
        "--gortex".to_string(),
        clean_exe,
        "--agent".to_string(),
        agent.to_string(),
    ];
    (bridge_exe, args)
}

pub fn gortex_bridge_mcp_entry(agent: &str, executable: &str, install_root: &Path) -> Value {
    let (bridge_exe, bridge_args) = gortex_bridge_command_args(agent, executable);

    if agent == "opencode" {
        let mut cmd_arr = vec![Value::String(bridge_exe)];
        cmd_arr.extend(bridge_args.into_iter().map(Value::String));

        let mut map = serde_json::Map::new();
        map.insert("type".to_string(), Value::String("local".to_string()));
        map.insert("command".to_string(), Value::Array(cmd_arr));
        map.insert("enabled".to_string(), Value::Bool(true));
        map.insert("environment".to_string(), Value::Object(gortex_mcp_env(install_root)));
        return Value::Object(map);
    }

    let mut map = serde_json::Map::new();
    map.insert("command".to_string(), Value::String(bridge_exe));
    map.insert(
        "args".to_string(),
        Value::Array(bridge_args.into_iter().map(Value::String).collect()),
    );
    map.insert("env".to_string(), Value::Object(gortex_mcp_env(install_root)));

    if agent == "copilot" {
        map.insert("type".to_string(), Value::String("local".to_string()));
    }
    if agent == "codex" {
        map.insert("startup_timeout_sec".to_string(), Value::Number(90.into()));
    }

    Value::Object(map)
}

pub fn gortex_mcp_entry(executable: &str, install_root: &Path, copilot: bool) -> Value {
    let agent = if copilot { "copilot" } else { "default" };
    gortex_bridge_mcp_entry(agent, executable, install_root)
}

pub fn gortex_antigravity_mcp_entry(executable: &str, install_root: &Path) -> Value {
    gortex_bridge_mcp_entry("antigravity", executable, install_root)
}

pub fn gortex_opencode_mcp_entry(executable: &str, install_root: &Path) -> Value {
    gortex_bridge_mcp_entry("opencode", executable, install_root)
}

pub fn gortex_codex_mcp_entry(executable: &str, install_root: &Path) -> Value {
    gortex_bridge_mcp_entry("codex", executable, install_root)
}

pub fn gortex_platform_mcp_entry(agent: &str, executable: &str, install_root: &Path) -> Value {
    gortex_bridge_mcp_entry(agent, executable, install_root)
}

pub fn normalize_gortex_line_endings(val: &str) -> String {
    val.replace("\r\n", "\n").replace('\r', "\n")
}

pub fn gortex_prompt_block(body: &str) -> String {
    let normalized = normalize_gortex_line_endings(body);
    let mut sep = "\n";
    if normalized.ends_with('\n') {
        sep = "";
    }
    format!("{}\n{}{}{}\n", GORTEX_RULES_START_MARKER, normalized, sep, GORTEX_RULES_END_MARKER)
}

pub fn gortex_marked_block(data: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(data);
    let start = text.find(GORTEX_RULES_START_MARKER)?;
    let end = text.rfind(GORTEX_RULES_END_MARKER)?;
    if end < start {
        return None;
    }
    let full_end = end + GORTEX_RULES_END_MARKER.len();
    Some(text[start..full_end].to_string())
}

pub fn upsert_gortex_prompt(path: &Path, body: &str) -> Result<(bool, String), String> {
    let text = if path.is_file() {
        fs::read_to_string(path).map_err(|e| format!("读取提示词文件失败: {}", e))?
    } else {
        String::new()
    };

    let block = gortex_prompt_block(body);
    let start = text.find(GORTEX_RULES_START_MARKER);
    let end_marker = text.rfind(GORTEX_RULES_END_MARKER);

    let next = if let (Some(s), Some(e)) = (start, end_marker) {
        if e >= s {
            let mut end = e + GORTEX_RULES_END_MARKER.len();
            if end < text.len() && text.as_bytes()[end] == b'\n' {
                end += 1;
            }
            format!("{}{}{}", &text[..s], block, &text[end..])
        } else {
            format!("{}\n\n{}", text.trim_end(), block)
        }
    } else if text.trim().is_empty() {
        block.clone()
    } else {
        format!("{}\n\n{}", text.trim_end(), block)
    };

    let fp = gortex_artifact_fingerprint(block.as_bytes());
    if next == text {
        return Ok((false, fp));
    }

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::write(path, next).map_err(|e| format!("写入提示词文件失败: {}", e))?;
    Ok((true, fp))
}

pub const GORTEX_BUILTIN_HEADER_ZH: &str = "## Gortex MCP 协作入口规范";
pub const GORTEX_BUILTIN_HEADER_EN: &str = "## Gortex MCP collaboration entry rules";

/// 生成注入各平台全局规则入口的极简内置引导提示词（全量启用基线；索引与细则位于当前语言的项目 `.gortex/` 文档）
///
/// [母本同步审查必读]
/// 本函数及下方 `gortex_builtin_prompt_body_english`、`gortex_builtin_prompt_body_for_language` 中的内置规则文案
/// 与根目录 `gortex/*.md`、`gortex/gortex母本提示词/中文`、`gortex/gortex母本提示词/English` 及 `prompt_language.rs`
/// 文件名映射强耦合。后续分析或审查代码时，必须同步核对三处母本及特殊文件名映射；
/// 若规范或文件名变化，必须在总结中明确列出需要同步的代码差异。
pub fn gortex_builtin_prompt_body() -> &'static str {
    r#"## Gortex MCP 协作入口规范

在已纳管项目中进行代码探测、检索、精读、分析与编辑时，**必须全程使用 Gortex MCP 闭环完成，严禁与宿主原生读写/搜索/编辑工具混用**；不禁用宿主原生工具，但原生工具**仅限用于：读取 `.gortex/*.md` 规范、直接读取 Gortex 输出截断/落盘文件、Git 及编译/测试/运行调试、以及未纳管或被排除目录**（调试中涉及搜、读、改已纳管源码时仍须回到 Gortex MCP）。**全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认**。

1. **前置必读与未纳管兜底**：使用 Gortex MCP 之前，必须先使用宿主原生只读工具完整读取目标项目下的 `.gortex/使用gortex-mcp前必读内容.md`；**`.gortex/` 目录已经具备各个检索、精读、分析、改码的完整命令需求**，首次调用任一业务门面前，必须先按该索引完整读取对应分文档，**严禁跳过分文档凭 Schema 猜参调用**。若当前目录无此文件，先一跳 `workspace.repos` 核对目标路径是否命中 `members[].path`：命中则改读目标项目下的 `.gortex/使用gortex-mcp前必读内容.md`；未命中说明未纳管，直接使用宿主原生工具。
2. **严禁 CLI `--help` 与 `help` 干扰**：**严禁在终端运行任何 `gortex` CLI 命令**，绝对不能使用 `gortex --help`、`gortex -help`、`gortex <子命令> --help`、`gortex call` 等（MCP 不可用时直接报错停步）。**严禁调用 `explore`、`view`、`analyze(kind:"help")`、`search(ast, detector:"help")`，严禁开局空转 `capabilities`**（仅严格对照分文档仍报参数错误时，才允许对单个报错操作调一次 `capabilities(detail:"schema")`）。
3. **跨仓隔离与同会话免重复读取**：多仓或 `unbound_global` 时按工作区匹配 `members[].path` 锁定 `repo` 前缀，非跨仓任务显式限定 `options.repo` 或 `<repo>/` 前缀，不扫描无关项目，亦不随意调用 `set_active_project`。所有已 `track` 项目的 `.gortex/` 同源，**同一会话已完整载入过必读或分文档后，切换至其他已 `track` 项目时无需重复读取**。"#
}

/// Exact straight English translation of `gortex_builtin_prompt_body()`.
pub fn gortex_builtin_prompt_body_english() -> &'static str {
    r#"## Gortex MCP collaboration entry rules

When discovering, searching, close-reading, analyzing, and editing code in a tracked project, **you must complete the whole process through the Gortex MCP closed loop; mixing host native read/write/search/edit tools with Gortex MCP is strictly forbidden**. Host native tools are not disabled, but they are **strictly limited to: reading `.gortex/*.md` rules, directly reading Gortex truncated/spill files, Git and compile/test/runtime debugging, and untracked or excluded directories** (when debugging involves searching, reading, or editing tracked source, you must return to Gortex MCP). **All tools, file reads/writes, and terminal commands throughout the entire process must use UTF-8 encoding; using any other encoding or format requires explicit user confirmation in advance**.

1. **Prerequisites and untracked fallback**: before using Gortex MCP, you must first use a host native read-only tool to read `.gortex/before-using-gortex-mcp.md` in the target project completely; **the `.gortex/` directory already contains the complete command requirements for search, close reading, analysis, and editing**. Before the first call to any business facade, read its matching subdocument according to that index, and **never skip the subdocument and guess parameters from the Schema**. If the current directory does not have this file, call `workspace.repos` once to check whether the target path matches `members[].path`: if matched, read `.gortex/before-using-gortex-mcp.md` in the target project instead; if not matched, it is untracked and you should use host native tools directly.
2. **Strictly forbid CLI `--help` and `help` interference**: **never run any `gortex` CLI command in a terminal**, including `gortex --help`, `gortex -help`, `gortex <subcommand> --help`, `gortex call`, etc. (if MCP is unavailable, report the error and stop). **Never call `explore`, `view`, `analyze(kind:"help")`, `search(ast, detector:"help")`, and never issue an empty `capabilities` probe at startup** (only after strictly checking the subdocument and still receiving a parameter error may you call `capabilities(detail:"schema")` once for that single failing operation).
3. **Cross-repository isolation and same-session reuse**: in multi-repository or `unbound_global` mode, match `members[].path` to the workspace to lock the `repo` prefix; for non-cross-repository tasks explicitly restrict `options.repo` or the `<repo>/` prefix, do not scan unrelated projects, and do not call `set_active_project` casually. All tracked projects share the same `.gortex/` source; **once the prerequisite or a subdocument has been fully loaded in the same session, you do not need to read it again when switching to another tracked project**."#
}

fn append_task_tracking_rule(language: PromptLanguage, body: String) -> String {
    let task_rule = match language {
        PromptLanguage::Chinese => GORTEX_TASK_TRACKING_RULE_ZH,
        PromptLanguage::English => GORTEX_TASK_TRACKING_RULE_EN,
    };
    if body.contains(task_rule) {
        body
    } else {
        format!("{}\n\n{}", body.trim_end(), task_rule)
    }
}

fn gortex_builtin_prompt_body_english_for_docs(
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let Some(enabled) = enabled_docs else {
        return gortex_builtin_prompt_body_english().to_string();
    };
    if is_all_prompt_doc_keys_enabled(enabled) {
        return gortex_builtin_prompt_body_english().to_string();
    }

    let required_enabled = doc_enabled_by_key(enabled, "required");
    let enabled_subdocs: Vec<&str> = PROMPT_DOC_KEYS
        .iter()
        .copied()
        .filter(|&key| key != "required" && doc_enabled_by_key(enabled, key))
        .filter_map(|key| prompt_doc_filename(PromptLanguage::English, key))
        .collect();

    if required_enabled && !enabled_subdocs.is_empty() {
        return gortex_builtin_prompt_body_english().to_string();
    }

    let any_doc_enabled = required_enabled || !enabled_subdocs.is_empty();
    let allow_docs_note = if !any_doc_enabled {
        "directly reading Gortex truncated/spill files, Git and compile/test/runtime debugging, and untracked or excluded directories"
    } else {
        "reading `.gortex/*.md` rules, directly reading Gortex truncated/spill files, Git and compile/test/runtime debugging, and untracked or excluded directories"
    };

    let required_name = prompt_doc_filename(PromptLanguage::English, "required")
        .unwrap_or("before-using-gortex-mcp.md");
    let step_one = if required_enabled {
        format!(
            "1. **Prerequisites and untracked fallback**: before using Gortex MCP, you must first use a host native read-only tool to read `.gortex/{required_name}` in the target project completely (only this overview document is currently enabled). If the current directory does not have this file, call `workspace.repos` once to check whether the target path matches `members[].path`: if matched, read `.gortex/{required_name}` in the target project instead; if not matched, it is untracked and you should use host native tools directly."
        )
    } else if !enabled_subdocs.is_empty() {
        let doc_list = enabled_subdocs
            .iter()
            .map(|name| format!("`.gortex/{}`", name))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "1. **Read enabled subdocuments on demand and untracked fallback**: before the first call to the corresponding business facade, first use a host native read-only tool to read the enabled subdocument under `.gortex/` in the target project completely (currently enabled: {doc_list}; for facades without deployed subdocuments, call directly according to the tool contract). If the current directory has no `.gortex/`, call `workspace.repos` once to check whether the target path matches `members[].path`: if not matched, it is untracked and you should use host native tools directly."
        )
    } else {
        "1. **Untracked fallback**: call directly according to the Gortex MCP tool definitions; if the current directory may be untracked, call `workspace.repos` once to check whether the target path matches `members[].path`: if not matched, it is untracked and you should use host native tools directly.".to_string()
    };

    let cap_note = if !any_doc_enabled {
        "only after an error may you call `capabilities(detail:\"schema\")` once for that single failing operation"
    } else {
        "only after strictly checking the enabled `.gortex/` subdocument and still receiving a parameter error may you call `capabilities(detail:\"schema\")` once for that single failing operation"
    };

    let step_three_tail = if !any_doc_enabled {
        "When switching to another tracked project, continue following the current tool contracts."
    } else {
        "All tracked projects share the same `.gortex/` source; **once an enabled document has been fully loaded in the same session, you do not need to read it again when switching to another tracked project**."
    };

    format!(
        "## Gortex MCP collaboration entry rules\n\nWhen discovering, searching, close-reading, analyzing, and editing code in a tracked project, **you must complete the whole process through the Gortex MCP closed loop; mixing host native read/write/search/edit tools with Gortex MCP is strictly forbidden**. Host native tools are not disabled, but they are **strictly limited to: {allow_docs_note}** (when debugging involves searching, reading, or editing tracked source, you must return to Gortex MCP). **All tools, file reads/writes, and terminal commands throughout the entire process must use UTF-8 encoding; using any other encoding or format requires explicit user confirmation in advance**.\n\n{step_one}\n2. **Strictly forbid CLI `--help` and `help` interference**: **never run any `gortex` CLI command in a terminal**, including `gortex --help`, `gortex -help`, `gortex <subcommand> --help`, `gortex call`, etc. (if MCP is unavailable, report the error and stop). **Never call `explore`, `view`, `analyze(kind:\"help\")`, `search(ast, detector:\"help\")`, and never issue an empty `capabilities` probe at startup** ({cap_note}).\n3. **Cross-repository isolation and same-session reuse**: in multi-repository or `unbound_global` mode, match `members[].path` to the workspace to lock the `repo` prefix; for non-cross-repository tasks explicitly restrict `options.repo` or the `<repo>/` prefix, do not scan unrelated projects, and do not call `set_active_project` casually. {step_three_tail}"
    )
}

pub fn gortex_builtin_prompt_body_for_language(
    language: PromptLanguage,
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let base = match language {
        PromptLanguage::English => gortex_builtin_prompt_body_english_for_docs(enabled_docs),
        PromptLanguage::Chinese => gortex_builtin_prompt_body_for_docs_zh(enabled_docs),
    };
    append_task_tracking_rule(language, base)
}

fn is_all_prompt_docs_enabled(enabled_docs: &BTreeSet<String>) -> bool {
    is_all_prompt_doc_keys_enabled(enabled_docs)
}

/// 根据 UI 勾选的 `.gortex/*.md` 文档动态生成当前语言的全局/Cursor 内置提示词正文，并附带同语言 Todo 规范。
pub fn gortex_builtin_prompt_body_for_docs(
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let language = crate::tools::gortex::prompt_language::current_prompt_language();
    gortex_builtin_prompt_body_for_language(language, enabled_docs)
}

fn gortex_builtin_prompt_body_for_docs_zh(
    enabled_docs: Option<&BTreeSet<String>>,
) -> String {
    let Some(enabled) = enabled_docs else {
        return gortex_builtin_prompt_body().to_string();
    };
    if is_all_prompt_docs_enabled(enabled) {
        return gortex_builtin_prompt_body().to_string();
    }

    let required_enabled = doc_enabled_by_key(enabled, "required");
    let enabled_subdocs: Vec<&str> = PROMPT_DOC_KEYS
        .iter()
        .copied()
        .filter(|&key| key != "required" && doc_enabled_by_key(enabled, key))
        .filter_map(|key| prompt_doc_filename(PromptLanguage::Chinese, key))
        .collect();

    if required_enabled && !enabled_subdocs.is_empty() {
        return gortex_builtin_prompt_body().to_string();
    }

    let any_doc_enabled = required_enabled || !enabled_subdocs.is_empty();
    let allow_docs_note = if !any_doc_enabled {
        "直接读取 Gortex 输出截断/落盘文件、Git 及编译/测试/运行调试、以及未纳管或被排除目录"
    } else {
        "读取 `.gortex/*.md` 规范、直接读取 Gortex 输出截断/落盘文件、Git 及编译/测试/运行调试、以及未纳管或被排除目录"
    };

    let required_name = prompt_doc_filename(PromptLanguage::Chinese, "required")
        .unwrap_or(GORTEX_REQUIRED_PROMPT_FILE);
    let step_one = if required_enabled {
        format!(
            "1. **前置必读与未纳管兜底**：使用 Gortex MCP 之前，必须先使用宿主原生只读工具完整读取目标项目下的 `.gortex/{required_name}`（当前仅启用该总览文档）。若当前目录无此文件，先一跳 `workspace.repos` 核对目标路径是否命中 `members[].path`：命中则改读目标项目下的 `.gortex/{required_name}`；未命中说明未纳管，直接使用宿主原生工具。"
        )
    } else if !enabled_subdocs.is_empty() {
        let doc_list = enabled_subdocs
            .iter()
            .map(|name| format!("`.gortex/{}`", name))
            .collect::<Vec<_>>()
            .join("、");
        format!(
            "1. **按需读分文档与未纳管兜底**：首次调用对应业务门面前，先使用宿主原生只读工具完整读取目标项目 `.gortex/` 下已启用的对应分文档（当前已启用：{}；未部署分文档的门面直接按工具契约调用）。若当前目录无 `.gortex/`，先一跳 `workspace.repos` 核对目标路径是否命中 `members[].path`：未命中说明未纳管，直接使用宿主原生工具。",
            doc_list
        )
    } else {
        "1. **未纳管兜底**：直接按 Gortex MCP 工具定义调用；若当前目录疑似未纳管，先一跳 `workspace.repos` 核对目标路径是否命中 `members[].path`：未命中说明未纳管，直接使用宿主原生工具。".to_string()
    };

    let cap_note = if !any_doc_enabled {
        "仅报错后才允许对单个报错操作调一次 `capabilities(detail:\"schema\")`"
    } else {
        "仅严格对照已启用 `.gortex/` 分文档仍报参数错误时，才允许对单个报错操作调一次 `capabilities(detail:\"schema\")`"
    };

    let step_three_tail = if !any_doc_enabled {
        "切换至其他已 `track` 项目时沿用当前工具契约即可。"
    } else {
        "所有已 `track` 项目的 `.gortex/` 同源，**同一会话已完整载入过已启用文档后，切换至其他已 `track` 项目时无需重复读取**。"
    };

    format!(
        "## Gortex MCP 协作入口规范\n\n在已纳管项目中进行代码探测、检索、精读、分析与编辑时，**必须全程使用 Gortex MCP 闭环完成，严禁与宿主原生读写/搜索/编辑工具混用**；不禁用宿主原生工具，但原生工具**仅限用于：{}**（调试中涉及搜、读、改已纳管源码时仍须回到 Gortex MCP）。**全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认**。\n\n{}\n2. **严禁 CLI `--help` 与 `help` 干扰**：**严禁在终端运行任何 `gortex` CLI 命令**，绝对不能使用 `gortex --help`、`gortex -help`、`gortex <子命令> --help`、`gortex call` 等（MCP 不可用时直接报错停步）。**严禁调用 `explore`、`view`、`analyze(kind:\"help\")`、`search(ast, detector:\"help\")`，严禁开局空转 `capabilities`**（{}）。\n3. **跨仓隔离与同会话免重复读取**：多仓或 `unbound_global` 时按工作区匹配 `members[].path` 锁定 `repo` 前缀，非跨仓任务显式限定 `options.repo` 或 `<repo>/` 前缀，不扫描无关项目，亦不随意调用 `set_active_project`。{}",
        allow_docs_note, step_one, cap_note, step_three_tail
    )
}

pub fn prompt_block_matches_language(block: &str, language: PromptLanguage) -> bool {
    match language {
        PromptLanguage::Chinese => block.contains(GORTEX_BUILTIN_HEADER_ZH),
        PromptLanguage::English => block.contains(GORTEX_BUILTIN_HEADER_EN),
    }
}

pub fn prompt_file_matches_language(path: &Path, language: PromptLanguage) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let Some(block) = gortex_marked_block(&bytes) else {
        return false;
    };
    prompt_block_matches_language(&block, language)
}

fn render_english_required_prompt_doc_bytes(
    raw_bytes: &[u8],
    enabled: &BTreeSet<String>,
) -> Vec<u8> {
    let text = String::from_utf8_lossy(raw_bytes);
    let has_crlf = text.contains("\r\n");
    let line_ending = if has_crlf { "\r\n" } else { "\n" };
    let edit_enabled = doc_enabled_by_key(enabled, "edit");
    let mut out_lines: Vec<String> = Vec::new();

    for raw_line in normalize_gortex_line_endings(&text).lines() {
        let mut line = raw_line.to_string();

        if line.starts_with("  - **Daily core") {
            let items = [
                ("search", "before code search, read `.gortex/search.md`"),
                (
                    "read",
                    "before close-reading source/files, read `.gortex/read.md`",
                ),
                ("edit", "before editing, read `.gortex/edit.md`"),
            ]
            .into_iter()
            .filter(|(key, _)| doc_enabled_by_key(enabled, key))
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            line = format!("  - **Daily core (read before the first call)**: {}.", items.join("; "));
        } else if line.starts_with("  - **Specialized advanced facades") {
            let items = [
                ("refactor", "`.gortex/refactor.md` (semantic refactoring, rename/delete)"),
                (
                    "change",
                    "`.gortex/change.md` (pre-change impact and write-receipt checks)",
                ),
                (
                    "analyze",
                    "`.gortex/analyze.md` (static graph analysis and architecture metrics)",
                ),
                (
                    "relations",
                    "`.gortex/relations.md` (relation graph hub `relations`)",
                ),
                ("trace", "`.gortex/trace.md` (trace hub `trace`)"),
                (
                    "other",
                    "`.gortex/other.md` (`session` unlock and `capabilities` fallback notes)",
                ),
            ]
            .into_iter()
            .filter(|(key, _)| doc_enabled_by_key(enabled, key))
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            line = format!(
                "  - **Specialized advanced facades (read before the first call to the corresponding facade)**: {}.",
                items.join(", ")
            );
        } else if line.starts_with("Rule: stable editing route") && !edit_enabled {
            line = line.replace(" (details in `.gortex/edit.md`)", "");
        } else if line.contains("Follow the subdocument for expansion, three-failure circuit breaking, and timeout verification.")
            && !edit_enabled
        {
            line = line.replace(
                " Follow the subdocument for expansion, three-failure circuit breaking, and timeout verification.",
                "",
            );
        } else if line.starts_with("> Summary (general analysis/editing path") {
            let search_step = if doc_enabled_by_key(enabled, "search") {
                "read `.gortex/search.md` and use `search` to locate precisely"
            } else {
                "use `search` to locate precisely"
            };
            let read_step = if doc_enabled_by_key(enabled, "read") {
                "read `.gortex/read.md` and use unfolded `read` to inspect source"
            } else {
                "use unfolded `read` to inspect source"
            };
            let rel_step = if doc_enabled_by_key(enabled, "relations") {
                "read `.gortex/relations.md` and use `relations` to check impact"
            } else {
                "use `relations` to check impact"
            };
            let edit_step = match (
                doc_enabled_by_key(enabled, "edit"),
                doc_enabled_by_key(enabled, "refactor"),
            ) {
                (true, true) => "read `.gortex/edit.md`/`.gortex/refactor.md` and perform stable edits",
                (true, false) => "read `.gortex/edit.md` and perform stable edits",
                (false, true) => "read `.gortex/refactor.md` and perform stable edits",
                (false, false) => "perform stable edits",
            };
            let extra_docs = ["change", "trace", "analyze"]
                .into_iter()
                .filter(|key| doc_enabled_by_key(enabled, key))
                .map(|key| format!("`{}`", key))
                .collect::<Vec<_>>();
            let extra_clause = if extra_docs.is_empty() {
                String::new()
            } else {
                format!(
                    "For {}, read the matching `.md` before selecting an operation; ",
                    extra_docs.join(", ")
                )
            };
            line = format!(
                "> Summary (general analysis/editing path; **before each first call to an enabled facade, first read its matching `.gortex/*.md` subdocument**): `workspace.repos` identifies the repository prefix → {} → {} → {} → {} → native compile/test/`git` closes the loop. {}**never run any Gortex CLI command from a terminal (including `--help`/`-help`), never call `help`, and never issue an empty `capabilities` probe**.",
                search_step, read_step, rel_step, edit_step, extra_clause
            );
        }

        out_lines.push(line);
    }

    let mut rendered = out_lines.join(line_ending);
    if text.ends_with('\n') && !rendered.ends_with('\n') {
        rendered.push_str(line_ending);
    }
    rendered.into_bytes()
}

/// 根据 UI 开关动态渲染指定语言的项目级 `.gortex/*.md` 写入内容：
/// - 保持根目录 `gortex/` 母本源码完全只读；中文与英文总览文档都按当前开关裁剪未启用分文档的索引引用；
/// - 其余 9 份子文档或全选态原样透传对应语言目录中的嵌入字节，不做额外改写。
///
/// [母本同步审查必读]
/// 中文总览按中文锚点裁剪，英文总览按英文锚点裁剪；两种语言的特殊文件名均由 `prompt_language.rs` 映射。
/// 后续若用户改进根目录 `gortex/*.md`、双语目录或新增/改名分文档，审查时必须同步读取三处母本并核对这些锚点与映射；
/// 若母本或文件名变化而此处尚未适配，必须在分析总结中明确列出。
pub fn render_gortex_prompt_doc_bytes_for_language(
    language: PromptLanguage,
    doc_name: &str,
    raw_bytes: &[u8],
    enabled_docs: Option<&BTreeSet<String>>,
) -> Vec<u8> {
    let Some(enabled) = enabled_docs else {
        return raw_bytes.to_vec();
    };
    let required_name =
        prompt_doc_filename(language, "required").unwrap_or(GORTEX_REQUIRED_PROMPT_FILE);
    if doc_name != required_name || is_all_prompt_docs_enabled(enabled) {
        return raw_bytes.to_vec();
    }
    if matches!(language, PromptLanguage::English) {
        return render_english_required_prompt_doc_bytes(raw_bytes, enabled);
    }

    let text = String::from_utf8_lossy(raw_bytes);
    let has_crlf = text.contains("\r\n");
    let line_ending = if has_crlf { "\r\n" } else { "\n" };
    let edit_enabled = doc_enabled_by_key(enabled, "edit");

    let mut out_lines: Vec<String> = Vec::new();
    for raw_line in normalize_gortex_line_endings(&text).lines() {
        let mut line = raw_line.to_string();

        if line.starts_with("  - **日常核心") {
            let items: Vec<&str> = [
                ("search", "准备代码检索前先读 `.gortex/search.md`"),
                ("read", "准备精读源码/文件前先读 `.gortex/read.md`"),
                ("edit", "准备改码前先读 `.gortex/edit.md`"),
            ]
            .into_iter()
            .filter(|(k, _)| doc_enabled_by_key(enabled, k))
            .map(|(_, v)| v)
            .collect();
            if items.is_empty() {
                continue;
            }
            line = format!("  - **日常核心（首次调用前必读）**：{}。", items.join("；"));
        } else if line.starts_with("  - **专项进阶") {
            let items: Vec<&str> = [
                ("refactor", "`.gortex/refactor.md`（语义重构与重命名/删除）"),
                ("change", "`.gortex/change.md`（改前影响预判与写回执校验）"),
                ("analyze", "`.gortex/analyze.md`（静态图谱分析与架构度量）"),
                ("relations", "`.gortex/relations.md`（关系网络中枢 `relations`）"),
                ("trace", "`.gortex/trace.md`（链路追踪中枢 `trace`）"),
                ("other", "`.gortex/其他.md`（`session` 会话解锁与 `capabilities` 兜底说明）"),
            ]
            .into_iter()
            .filter(|(k, _)| doc_enabled_by_key(enabled, k))
            .map(|(_, v)| v)
            .collect();
            if items.is_empty() {
                continue;
            }
            line = format!("  - **专项进阶（首次调用对应门面前必读）**：{}。", items.join("、"));
        } else if line.starts_with("铁律：稳态编辑路由总纲") && !edit_enabled {
            line = line.replace("（细则见 `.gortex/edit.md`）", "");
        } else if line.contains("细则按 `.gortex/edit.md` 执行") && !edit_enabled {
            line = line.replace("；扩窗、三连失败熔断与超时核实细则按 `.gortex/edit.md` 执行。", "。");
        } else if line.starts_with("> 总结（通用分析与改码主链路") {
            let search_step = if doc_enabled_by_key(enabled, "search") {
                "读 `.gortex/search.md` 后用 `search` 精确定位"
            } else {
                "用 `search` 精确定位"
            };
            let read_step = if doc_enabled_by_key(enabled, "read") {
                "读 `.gortex/read.md` 后用 `read` 精读未折叠原文"
            } else {
                "用 `read` 精读未折叠原文"
            };
            let rel_step = if doc_enabled_by_key(enabled, "relations") {
                "读 `.gortex/relations.md` 后用 `relations` 核对影响"
            } else {
                "用 `relations` 核对影响"
            };
            let edit_step = match (
                doc_enabled_by_key(enabled, "edit"),
                doc_enabled_by_key(enabled, "refactor"),
            ) {
                (true, true) => "读 `.gortex/edit.md`/`.gortex/refactor.md` 后稳态修改",
                (true, false) => "读 `.gortex/edit.md` 后稳态修改",
                (false, true) => "读 `.gortex/refactor.md` 后稳态修改",
                (false, false) => "稳态修改",
            };
            let extra_docs: Vec<&str> = [
                ("change", "`change`"),
                ("trace", "`trace`"),
                ("analyze", "`analyze`"),
            ]
            .into_iter()
            .filter(|(k, _)| doc_enabled_by_key(enabled, k))
            .map(|(_, label)| label)
            .collect();
            let extra_clause = if extra_docs.is_empty() {
                String::new()
            } else {
                format!("其余 {} 先读对应 `.md` 再选用；", extra_docs.join("、"))
            };
            line = format!(
                "> 总结（通用分析与改码主链路，**每步首次调用已启用门面前须先读对应 `.gortex/*.md` 分文档**）：`workspace.repos` 定仓认前缀 → {} → {} → {} → {} → 原生编译/测试/`git` 闭环验证；{}**严禁在终端运行任何 `gortex` CLI 命令（含 `--help`/`-help`），严禁调用 `help` 或空转 `capabilities`**。",
                search_step, read_step, rel_step, edit_step, extra_clause
            );
        }

        out_lines.push(line);
    }

    let mut rendered = out_lines.join(line_ending);
    if text.ends_with('\n') && !rendered.ends_with('\n') {
        rendered.push_str(line_ending);
    }
    rendered.into_bytes()
}

pub fn render_gortex_prompt_doc_bytes(
    doc_name: &str,
    raw_bytes: &[u8],
    enabled_docs: Option<&BTreeSet<String>>,
) -> Vec<u8> {
    let language = crate::tools::gortex::prompt_language::current_prompt_language();
    render_gortex_prompt_doc_bytes_for_language(language, doc_name, raw_bytes, enabled_docs)
}

/// 轻量级首尾边界核对：只校验规范化后的首尾各 10 个字符及受管起止标记，不做 1:1 全文内容比对。
///
/// 设计说明：
/// 1. 全局提示词（`AGENTS.md` / `CLAUDE.md` / `GEMINI.md` 等）与 Cursor 规则可能和用户自己的规则共存，
///    因此保留不可见 HTML 起止标记定界，确保跨版本升级/移除 MCP 时能精准剥离旧块且不误删用户规则；
/// 2. 状态检查与完整性判断仅比对首尾各 10 字符及标记存在性，不核对正文细节，避免动态开关裁剪导致的 1:1 校验开销；
/// 3. 真正写入（点开关、注册 MCP、自愈重建）时，直接以内置 exe 最新计算结果整段覆盖边界区间。
pub fn prompt_block_matches_head_tail(block: &str, expected_block: &str) -> bool {
    let norm_block = normalize_gortex_line_endings(block).trim().to_string();
    let norm_expected = normalize_gortex_line_endings(expected_block).trim().to_string();
    if norm_block.is_empty() || norm_expected.is_empty() {
        return false;
    }
    let exp_chars = norm_expected.chars().count();
    let head_len = 10usize.min(exp_chars);
    let tail_len = 10usize.min(exp_chars);
    let block_head: String = norm_block.chars().take(head_len).collect();
    let expected_head: String = norm_expected.chars().take(head_len).collect();
    let block_tail: String = norm_block
        .chars()
        .rev()
        .take(tail_len)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let expected_tail: String = norm_expected
        .chars()
        .rev()
        .take(tail_len)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    block_head == expected_head
        && block_tail == expected_tail
        && norm_block.starts_with(GORTEX_RULES_START_MARKER)
        && norm_block.ends_with(GORTEX_RULES_END_MARKER)
}

pub fn cleanup_legacy_global_prompts(install_root: &Path) {
    // 仅清理早期版本遗留在安装目录下的单文件提示词；各平台全局内置提示词仍由注册/移除 MCP 维护
    let legacy_doc = install_root.join("gortex提示词.md");
    if legacy_doc.is_file() {
        let _ = fs::remove_file(&legacy_doc);
    }
}

pub fn has_legacy_global_prompt_artifacts(install_root: &Path) -> bool {
    install_root.join("gortex提示词.md").is_file()
}

// =========================================================================
// [LEGACY-COMPAT] 旧版提示词兼容清理专区
// -------------------------------------------------------------------------
// 历史背景：
// 在 v1.0.8 及之前版本中，提示词以 24KB 完整文本直接内联写入各平台配置，
// 且旧版 remove_gortex_prompt 依赖严格的 SHA-256 指纹校验，导致用户在
// 升级新版后点击“移除 MCP”时无法清理旧版遗留的内联提示词。
// 此外，部分旧配置可能残留单边未闭合标记或旧格式。
//
// 职责定位：
// 1. 无视 SHA-256 指纹比对，只要含有旧版特征或旧版标记，无条件安全摘除；
// 2. 识别并清理未完全闭合的破损单边标记块（如只有 start 没有 end）；
// 3. 识别旧版特征词并剥离孤立遗留段落。
//
// 废弃规划：
// 待后续版本（如 v1.2.0）用户全部迁移完成后，可将本模块代码及对应调用整体删除。
// =========================================================================
pub mod legacy_prompt_compat {
    use super::*;

    pub const LEGACY_KEYWORD_SYNTAX: &str = "【语法说明】";
    pub const LEGACY_KEYWORD_PRINCIPLE: &str = "Gortex 是对其 track 仓库全生命周期";

    pub fn is_legacy_prompt_content(content: &str) -> bool {
        content.contains(LEGACY_KEYWORD_SYNTAX) || content.contains(LEGACY_KEYWORD_PRINCIPLE)
    }

    pub fn clean_dangling_markers(text: &str) -> (bool, String) {
        let has_start = text.contains(GORTEX_RULES_START_MARKER);
        let has_end = text.contains(GORTEX_RULES_END_MARKER);

        if has_start && !has_end {
            if let Some(idx) = text.find(GORTEX_RULES_START_MARKER) {
                let cleaned = text[..idx].trim_end().to_string();
                let result = if cleaned.is_empty() { String::new() } else { format!("{}\n", cleaned) };
                return (true, result);
            }
        } else if !has_start && has_end {
            if let Some(idx) = text.find(GORTEX_RULES_END_MARKER) {
                let mut after = idx + GORTEX_RULES_END_MARKER.len();
                if after < text.len() && text.as_bytes()[after] == b'\n' {
                    after += 1;
                }
                let cleaned = format!("{}{}", &text[..idx], &text[after..]).trim_end().to_string();
                let result = if cleaned.is_empty() { String::new() } else { format!("{}\n", cleaned) };
                return (true, result);
            }
        }
        (false, text.to_string())
    }

    pub fn cleanup_legacy_prompt_fallback(path: &Path, raw_text: &str) -> Result<bool, String> {
        let (dangling_cleaned, text_after_dangling) = clean_dangling_markers(raw_text);
        if dangling_cleaned {
            if text_after_dangling.trim().is_empty() {
                let _ = fs::remove_file(path);
            } else {
                fs::write(path, text_after_dangling)
                    .map_err(|e| format!("写入清理后的提示词文件失败: {}", e))?;
            }
            return Ok(true);
        }

        if is_legacy_prompt_content(raw_text) && !raw_text.contains(GORTEX_RULES_START_MARKER) {
            if let Some(start_idx) = raw_text.find(LEGACY_KEYWORD_SYNTAX).or_else(|| raw_text.find(LEGACY_KEYWORD_PRINCIPLE)) {
                let remaining = raw_text[..start_idx].trim_end().to_string();
                if remaining.is_empty() {
                    let _ = fs::remove_file(path);
                } else {
                    fs::write(path, format!("{}\n", remaining))
                        .map_err(|e| format!("清理旧版特征提示词失败: {}", e))?;
                }
                return Ok(true);
            }
        }

        Ok(false)
    }
}

pub fn remove_gortex_prompt(path: &Path, _fingerprint: &str) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let data = fs::read(path).map_err(|e| format!("读取提示词失败: {}", e))?;
    let text = String::from_utf8_lossy(&data);

    let start = text.find(GORTEX_RULES_START_MARKER);
    let end_marker = text.rfind(GORTEX_RULES_END_MARKER);

    // 标准闭合标记块移除（无论内部是新版外挂引导词还是旧版 24KB 内联长文，解除指纹死锁）
    if let (Some(s), Some(e)) = (start, end_marker) {
        if e >= s {
            let mut end = e + GORTEX_RULES_END_MARKER.len();
            if end < text.len() && text.as_bytes()[end] == b'\n' {
                end += 1;
            }

            let mut next = format!("{}{}", &text[..s], &text[end..]);
            next = next.trim_end_matches('\n').to_string();
            if !next.is_empty() {
                next.push('\n');
            }

            if next.trim().is_empty()
                || (path.extension().map(|e| e.eq_ignore_ascii_case("mdc")).unwrap_or(false)
                    && normalize_gortex_line_endings(&next).trim()
                        == normalize_gortex_line_endings(GORTEX_CURSOR_FRONTMATTER).trim())
            {
                let _ = fs::remove_file(path);
                cleanup_empty_prompt_parent_dirs(path);
                return Ok(true);
            }

            fs::write(path, next).map_err(|e| format!("更新提示词文件失败: {}", e))?;
            return Ok(true);
        }
    }

    // [LEGACY-COMPAT] 若未能按标准双标记块剥离，调用旧版兼容清理模块进行破损标记与孤立旧文兜底
    let cleaned = legacy_prompt_compat::cleanup_legacy_prompt_fallback(path, &text)?;
    if cleaned && !path.exists() {
        cleanup_empty_prompt_parent_dirs(path);
    }
    Ok(cleaned)
}

fn cleanup_empty_prompt_parent_dirs(path: &Path) {
    if let Some(parent) = path.parent() {
        let name = parent.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            "rules" | ".cursor" | ".github" | ".codex" | ".claude" | ".copilot" | "opencode" | ".gemini" | "config"
        ) && fs::remove_dir(parent).is_ok()
        {
            if name == "rules" {
                if let Some(grand) = parent.parent() {
                    if grand.file_name().and_then(|s| s.to_str()) == Some(".cursor") {
                        let _ = fs::remove_dir(grand);
                    }
                }
            } else if name == "config" {
                if let Some(grand) = parent.parent() {
                    if grand.file_name().and_then(|s| s.to_str()) == Some(".gemini") {
                        let _ = fs::remove_dir(grand);
                    }
                }
            }
        }
    }
}

/// 轻量级存在性检查：判断提示词文件中是否包含 Gortex 受管起止标记（不校验正文内容）。
pub fn prompt_markers_exist_at_path(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    let text = String::from_utf8_lossy(&bytes);
    match (text.find(GORTEX_RULES_START_MARKER), text.rfind(GORTEX_RULES_END_MARKER)) {
        (Some(s), Some(e)) => e >= s,
        _ => false,
    }
}

/// 轻量级存在性检查：判断平台全局 MCP 配置文件中是否存在 gortex 项（不校验配置参数或指纹）。
pub fn global_mcp_entry_exists_at_path(agent: &str, path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    match agent {
        "codex" => extract_codex_gortex_section(&content).0.is_some(),
        "opencode" => parse_jsonc_value(&content)
            .ok()
            .and_then(|v| v.get("mcp")?.get("gortex").cloned())
            .is_some(),
        _ => parse_jsonc_value(&content)
            .ok()
            .and_then(|v| v.get("mcpServers")?.get("gortex").cloned())
            .is_some(),
    }
}

pub fn gortex_cursor_frontmatter_info(value: &str) -> (usize, bool, bool) {
    let norm = normalize_gortex_line_endings(value);
    if !norm.starts_with("---\n") {
        return (0, false, false);
    }
    let rest = &norm[4..];
    let sep = match rest.find("\n---\n") {
        Some(idx) => idx,
        None => return (0, true, false),
    };
    let end = 4 + sep + 5;
    let frontmatter = &norm[..end];
    let valid = frontmatter.lines().any(|l| l.trim().eq_ignore_ascii_case("alwaysApply: true"));
    (end, true, valid)
}

pub fn upsert_gortex_cursor_prompt(path: &Path, body: &str) -> Result<(bool, String), String> {
    let text = if path.is_file() {
        fs::read_to_string(path).map_err(|e| format!("读取 Cursor MDC 失败: {}", e))?
    } else {
        String::new()
    };
    let norm_text = normalize_gortex_line_endings(&text);
    let block = gortex_prompt_block(body);
    let start = norm_text.find(GORTEX_RULES_START_MARKER);
    let end_marker = norm_text.rfind(GORTEX_RULES_END_MARKER);

    let next = if let (Some(s), Some(e)) = (start, end_marker) {
        if e >= s {
            let mut end = e + GORTEX_RULES_END_MARKER.len();
            if end < norm_text.len() && norm_text.as_bytes()[end] == b'\n' {
                end += 1;
            }
            let replaced = format!("{}{}{}", &norm_text[..s], block, &norm_text[end..]);
            let (_, present, valid) = gortex_cursor_frontmatter_info(&replaced);
            if !present {
                format!("{}{}", GORTEX_CURSOR_FRONTMATTER, replaced)
            } else if !valid {
                format!("{}{}", GORTEX_CURSOR_FRONTMATTER, &replaced[4..])
            } else {
                replaced
            }
        } else {
            format!("{}{}", GORTEX_CURSOR_FRONTMATTER, block)
        }
    } else if norm_text.trim().is_empty() {
        format!("{}{}", GORTEX_CURSOR_FRONTMATTER, block)
    } else {
        let (front_end, present, valid) = gortex_cursor_frontmatter_info(&norm_text);
        if !present {
            format!("{}{}\n\n{}", GORTEX_CURSOR_FRONTMATTER, block, norm_text)
        } else if !valid {
            format!("{}{}\n\n{}", GORTEX_CURSOR_FRONTMATTER, block, &norm_text[front_end..])
        } else {
            format!("{}{}{}", &norm_text[..front_end], block, &norm_text[front_end..])
        }
    };

    let fp = gortex_artifact_fingerprint(block.as_bytes());
    if next == norm_text {
        return Ok((false, fp));
    }

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::write(path, next).map_err(|e| format!("写入 Cursor MDC 失败: {}", e))?;
    Ok((true, fp))
}

pub fn quote_windows_executable(executable: &str) -> String {
    let clean = executable.trim();
    if clean.contains(' ') {
        format!("\"{}\"", clean)
    } else {
        clean.to_string()
    }
}

pub fn gortex_hook_command(agent: &str, executable: &str) -> String {
    match agent {
        "codex" => format!("{} hook --agent=codex --mode=enrich", quote_windows_executable(executable)),
        "claude" => gortex_claude_hook_command(executable),
        "copilot" => format!("{} hook --agent=copilot-cli", quote_windows_executable(executable)),
        "opencode" => format!("{} hook --agent=opencode", quote_windows_executable(executable)),
        "antigravity" | "gemini" => format!("{} hook --agent {}", quote_windows_executable(executable), agent),
        _ => format!("{} hook", quote_windows_executable(executable)),
    }
}

pub fn gortex_claude_hook_command(executable: &str) -> String {
    let posix = executable.trim().replace('\\', "/");
    if posix.is_empty() {
        return "gortex hook".to_string();
    }
    if posix.contains(' ') || posix.contains('\t') || posix.contains('\'') {
        format!("'{}' hook", posix.replace('\'', "'\\''"))
    } else {
        format!("{} hook", posix)
    }
}

pub fn gortex_copilot_hook_commands(executable: &str) -> (String, String) {
    let clean = executable.trim();
    let posix = clean.replace('\\', "/");
    let bash = if posix.is_empty() {
        "gortex hook --agent=copilot-cli".to_string()
    } else if posix.contains(' ') || posix.contains('\'') {
        format!("'{}' hook --agent=copilot-cli", posix.replace('\'', "'\\''"))
    } else {
        format!("{} hook --agent=copilot-cli", posix)
    };

    let powershell = if clean.is_empty() {
        "gortex hook --agent=copilot-cli".to_string()
    } else {
        format!("& '{}' hook --agent=copilot-cli", clean.replace('\'', "''"))
    };

    (bash, powershell)
}

fn cleanup_empty_global_mcp_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        let name = parent.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(name, ".cursor" | ".copilot" | "opencode" | "config" | ".gemini" | ".codex")
            && fs::remove_dir(parent).is_ok()
            && name == "config"
        {
            if let Some(grand) = parent.parent() {
                if grand.file_name().and_then(|s| s.to_str()) == Some(".gemini") {
                    let _ = fs::remove_dir(grand);
                }
            }
        }
    }
}

pub fn update_json_mcp_config_owned_at_path(
    agent: &str,
    path: &Path,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let is_opencode = agent == "opencode";
    let root_key = if is_opencode { "mcp" } else { "mcpServers" };
    let display_agent = if is_opencode { "OpenCode" } else { agent };

    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(path).map_err(|e| format!("读取 {} 配置失败: {}", display_agent, e))?;
        parse_jsonc_value(&content).map_err(|e| format!("解析 {} 配置失败（已中止写入以保护原有配置）: {}", display_agent, e))?
    } else {
        json!({})
    };

    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_ownership_key(agent, path);

    let servers = root.as_object_mut().and_then(|obj| {
        if !obj.contains_key(root_key) {
            obj.insert(root_key.to_string(), json!({}));
        }
        obj.get_mut(root_key)?.as_object_mut()
    });

    let servers = match servers {
        Some(s) => s,
        None => return Err(format!("{} 的 {} 不是对象", display_agent, root_key)),
    };

    let exists = servers.contains_key("gortex");
    let existing = servers.get("gortex").cloned().unwrap_or(Value::Null);

    if remove {
        if !exists {
            let had_key = ownership.platforms.remove(&key).is_some();
            if had_key {
                let _ = write_gortex_ownership(install_root, &ownership);
            }
            return Ok(false);
        }
        let owned = ownership.platforms.get(&key).cloned().unwrap_or_default();
        let looks_managed = if is_opencode {
            gortex_opencode_entry_looks_managed(&existing)
        } else {
            gortex_mcp_entry_looks_managed(&existing)
        };
        if (owned.fingerprint.is_empty() || owned.fingerprint != gortex_json_artifact_fingerprint(&existing))
            && !looks_managed
        {
            return Err(format!("{} 的 gortex MCP 已被用户修改，已保留", display_agent));
        }
        servers.remove("gortex");
        ownership.platforms.remove(&key);
    } else {
        let entry = if is_opencode {
            gortex_opencode_mcp_entry(executable, install_root)
        } else {
            gortex_platform_mcp_entry(agent, executable, install_root)
        };
        if exists {
            let owned = ownership.platforms.get(&key).cloned().unwrap_or_default();
            let looks_managed = if is_opencode {
                gortex_opencode_entry_looks_managed(&existing)
            } else {
                false
            };
            if !gortex_mcp_registration_allowed(&existing, &entry, &owned) && !looks_managed {
                return Err(format!("{} 已存在用户配置的 gortex MCP，已保留", display_agent));
            }
        }
        servers.insert("gortex".to_string(), entry.clone());
        ownership.platforms.insert(
            key,
            GortexOwnedMCP {
                fingerprint: gortex_json_artifact_fingerprint(&entry),
            },
        );
    }

    if servers.is_empty() {
        if let Some(obj) = root.as_object_mut() {
            obj.remove(root_key);
        }
    }

    if remove && root.as_object().map(|o| o.is_empty()).unwrap_or(false) {
        if path.is_file() {
            let _ = fs::remove_file(path);
            cleanup_empty_global_mcp_parent_dir(path);
        }
    } else {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
        fs::write(path, format!("{}\n", data)).map_err(|e| format!("写入 {} 失败: {}", path.display(), e))?;
    }
    write_gortex_ownership(install_root, &ownership)?;

    Ok(true)
}

pub fn update_json_mcp_config_owned(
    agent: &str,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let path = match gortex_config_path(agent) {
        Some(p) => p,
        None => return Ok(false),
    };
    update_json_mcp_config_owned_at_path(agent, &path, executable, install_root, remove)
}

pub fn update_opencode_mcp_config_owned(
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let path = match gortex_config_path("opencode") {
        Some(p) => p,
        None => return Ok(false),
    };
    update_json_mcp_config_owned_at_path("opencode", &path, executable, install_root, remove)
}

fn toml_strip_comment_outside_strings(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn toml_header_name(trimmed_line: &str) -> Option<&str> {
    let no_comment = toml_strip_comment_outside_strings(trimmed_line).trim();
    if no_comment.starts_with('[') && no_comment.ends_with(']') {
        Some(no_comment)
    } else {
        None
    }
}

fn is_codex_gortex_section_header(trimmed_line: &str) -> bool {
    let Some(hdr) = toml_header_name(trimmed_line) else {
        return false;
    };
    let inner = hdr.trim_start_matches('[').trim_end_matches(']').trim();
    inner == "mcp_servers.gortex" || inner.starts_with("mcp_servers.gortex.")
}

pub fn extract_codex_gortex_section(content: &str) -> (Option<String>, Vec<String>) {
    let mut extracted = Vec::new();
    let mut remaining = Vec::new();
    let mut skipping = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if is_codex_gortex_section_header(trimmed) {
            skipping = true;
            extracted.push(line.to_string());
            continue;
        }
        if skipping && trimmed.starts_with('[') && toml_header_name(trimmed).is_some() {
            skipping = false;
        }
        if skipping {
            extracted.push(line.to_string());
        } else {
            remaining.push(line.to_string());
        }
    }

    let block = if extracted.is_empty() {
        None
    } else {
        Some(extracted.join("\n"))
    };
    (block, remaining)
}

fn toml_parse_basic_or_literal_str(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        return serde_json::from_str::<String>(s).ok();
    }
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        return Some(s[1..s.len() - 1].to_string());
    }
    None
}

fn toml_parse_string_array(raw: &str) -> Option<Vec<Value>> {
    let s = raw.trim();
    if !(s.starts_with('[') && s.ends_with(']')) {
        return None;
    }
    let cleaned = strip_jsonc_comments_and_trailing_commas(s);
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&cleaned) {
        return Some(arr);
    }
    None
}

pub fn parse_codex_gortex_section_to_json(block: &str) -> Option<Value> {
    let mut root = serde_json::Map::new();
    let mut env = serde_json::Map::new();
    let mut current_subtable = "";
    let mut in_array_key: Option<String> = None;
    let mut array_acc = String::new();

    for raw_line in block.lines() {
        let no_comment = toml_strip_comment_outside_strings(raw_line).trim();
        if no_comment.is_empty() {
            continue;
        }
        if let Some(ref key_name) = in_array_key {
            array_acc.push(' ');
            array_acc.push_str(no_comment);
            if no_comment.ends_with(']') {
                if let Some(arr) = toml_parse_string_array(&array_acc) {
                    root.insert(key_name.clone(), Value::Array(arr));
                }
                in_array_key = None;
                array_acc.clear();
            }
            continue;
        }
        if let Some(hdr) = toml_header_name(no_comment) {
            let inner = hdr.trim_start_matches('[').trim_end_matches(']').trim();
            if inner == "mcp_servers.gortex" {
                current_subtable = "";
            } else if inner == "mcp_servers.gortex.env" {
                current_subtable = "env";
            } else {
                current_subtable = "other";
            }
            continue;
        }
        let Some((k_raw, v_raw)) = no_comment.split_once('=') else {
            continue;
        };
        let key = k_raw.trim().trim_matches(['"', '\'']).to_string();
        let val_raw = v_raw.trim();

        let val = if val_raw.starts_with('[') && !val_raw.ends_with(']') {
            in_array_key = Some(key.clone());
            array_acc = val_raw.to_string();
            continue;
        } else if let Some(arr) = toml_parse_string_array(val_raw) {
            Value::Array(arr)
        } else if let Some(s) = toml_parse_basic_or_literal_str(val_raw) {
            Value::String(s)
        } else if val_raw == "true" {
            Value::Bool(true)
        } else if val_raw == "false" {
            Value::Bool(false)
        } else if let Ok(num) = val_raw.parse::<i64>() {
            Value::Number(num.into())
        } else {
            Value::String(val_raw.to_string())
        };

        match current_subtable {
            "" => {
                root.insert(key, val);
            }
            "env" => {
                env.insert(key, val);
            }
            _ => {}
        }
    }

    if !env.is_empty() {
        root.insert("env".to_string(), Value::Object(env));
    }
    if root.is_empty() {
        None
    } else {
        Some(Value::Object(root))
    }
}

pub fn render_codex_toml_block(entry: &Value) -> Result<String, String> {
    let obj = entry
        .as_object()
        .ok_or_else(|| "Codex MCP 配置项不是对象".to_string())?;
    let mut lines = Vec::new();
    lines.push("[mcp_servers.gortex]".to_string());

    if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
        lines.push(format!(
            "command = \"{}\"",
            cmd.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    if let Some(args) = obj.get("args").and_then(|v| v.as_array()) {
        let args_toml = args
            .iter()
            .filter_map(|v| v.as_str())
            .map(|a| format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("args = [{}]", args_toml));
    }
    if let Some(cwd) = obj.get("cwd").and_then(|v| v.as_str()) {
        lines.push(format!(
            "cwd = \"{}\"",
            cwd.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    if let Some(timeout) = obj.get("startup_timeout_sec").and_then(|v| v.as_i64()) {
        lines.push(format!("startup_timeout_sec = {}", timeout));
    }
    if let Some(env_map) = obj.get("env").and_then(|v| v.as_object()) {
        if !env_map.is_empty() {
            lines.push("[mcp_servers.gortex.env]".to_string());
            let mut env_keys: Vec<&String> = env_map.keys().collect();
            env_keys.sort();
            for k in env_keys {
                if let Some(v) = env_map[k].as_str() {
                    lines.push(format!(
                        "{} = \"{}\"",
                        k,
                        v.replace('\\', "\\\\").replace('"', "\\\"")
                    ));
                }
            }
        }
    }

    Ok(format!("{}\r\n", lines.join("\r\n")))
}

pub fn join_codex_toml_with_block(remaining: &[String], toml_block: Option<&str>) -> String {
    let mut end = remaining.len();
    while end > 0 && remaining[end - 1].trim().is_empty() {
        end -= 1;
    }
    let mut start = 0;
    while start < end && remaining[start].trim().is_empty() {
        start += 1;
    }
    let prefix = if start < end {
        remaining[start..end].join("\r\n")
    } else {
        String::new()
    };

    match (prefix.is_empty(), toml_block) {
        (true, None) => String::new(),
        (false, None) => format!("{}\r\n", prefix),
        (true, Some(block)) => block.to_string(),
        (false, Some(block)) => format!("{}\r\n\r\n{}", prefix, block),
    }
}

pub fn codex_toml_entry_matches_expected(
    existing_block: Option<&str>,
    owned_fp: &str,
    remove: bool,
    desired_entry: &Value,
) -> Result<(), Option<Value>> {
    let Some(block) = existing_block else {
        return Ok(());
    };
    let parsed = parse_codex_gortex_section_to_json(block);
    let parsed_fp = parsed
        .as_ref()
        .map(gortex_json_artifact_fingerprint)
        .unwrap_or_default();
    let looks_managed = parsed
        .as_ref()
        .map(gortex_mcp_entry_looks_managed)
        .unwrap_or(false);

    if remove {
        let ownership_ok = !owned_fp.is_empty() && owned_fp == parsed_fp;
        if !ownership_ok && !looks_managed {
            return Err(parsed);
        }
    } else {
        let desired_fp = gortex_json_artifact_fingerprint(desired_entry);
        let ownership_ok = parsed_fp == desired_fp || (!owned_fp.is_empty() && owned_fp == parsed_fp);
        if !ownership_ok && !looks_managed {
            return Err(parsed);
        }
    }
    Ok(())
}

pub fn update_codex_mcp_config_owned_at_path(
    path: &Path,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let _codex_write_guard = CODEX_GLOBAL_CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let content = if path.is_file() {
        fs::read_to_string(path).map_err(|e| format!("读取 Codex config.toml 失败: {}", e))?
    } else {
        String::new()
    };

    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_ownership_key("codex", path);
    let owned_fp = ownership
        .platforms
        .get(&key)
        .map(|o| o.fingerprint.clone())
        .unwrap_or_default();

    let entry = gortex_codex_mcp_entry(executable, install_root);
    let entry_fp = gortex_json_artifact_fingerprint(&entry);
    let (existing_block, remaining) = extract_codex_gortex_section(&content);

    if remove {
        if existing_block.is_none() {
            let had_key = ownership.platforms.remove(&key).is_some();
            if had_key {
                let _ = write_gortex_ownership(install_root, &ownership);
            }
            return Ok(false);
        }
        if codex_toml_entry_matches_expected(existing_block.as_deref(), &owned_fp, true, &entry).is_err() {
            return Err("Codex 的 gortex MCP 已被用户修改，已保留".to_string());
        }
        let new_content = join_codex_toml_with_block(&remaining, None);
        if new_content.trim().is_empty() {
            if path.is_file() {
                let _ = fs::remove_file(path);
                cleanup_empty_global_mcp_parent_dir(path);
            }
        } else {
            if let Some(p) = path.parent() {
                let _ = fs::create_dir_all(p);
            }
            fs::write(path, new_content).map_err(|e| format!("写入 Codex config.toml 失败: {}", e))?;
        }
        ownership.platforms.remove(&key);
    } else {
        if codex_toml_entry_matches_expected(existing_block.as_deref(), &owned_fp, false, &entry).is_err() {
            return Err("Codex 已存在用户配置的 gortex MCP，已保留".to_string());
        }
        let toml_block = render_codex_toml_block(&entry)?;
        let new_content = join_codex_toml_with_block(&remaining, Some(&toml_block));

        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        fs::write(path, new_content).map_err(|e| format!("写入 Codex config.toml 失败: {}", e))?;
        ownership.platforms.insert(key, GortexOwnedMCP { fingerprint: entry_fp });
    }

    write_gortex_ownership(install_root, &ownership)?;
    Ok(true)
}

pub fn update_codex_mcp_config_owned(
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let path = match gortex_config_path("codex") {
        Some(p) => p,
        None => return Ok(false),
    };
    update_codex_mcp_config_owned_at_path(&path, executable, install_root, remove)
}

pub fn remove_legacy_antigravity_mcp(install_root: &Path) -> Result<bool, String> {
    let path = gortex_legacy_antigravity_config_path();
    if !path.is_file() {
        return Ok(false);
    }
    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_ownership_key("antigravity", &path);
    let has_owned_key = ownership.platforms.contains_key(&key);
    let content = fs::read_to_string(&path).unwrap_or_default();
    let mut removed = false;
    if let Ok(mut root) = parse_jsonc_value(&content) {
        let existing = root
            .get("mcpServers")
            .and_then(|s| s.get("gortex"))
            .cloned()
            .unwrap_or(Value::Null);
        if !existing.is_null() && (has_owned_key || gortex_mcp_entry_looks_managed(&existing)) {
            if let Some(servers) = root.get_mut("mcpServers").and_then(|s| s.as_object_mut()) {
                servers.remove("gortex");
                removed = true;
                if servers.is_empty() {
                    if let Some(obj) = root.as_object_mut() {
                        obj.remove("mcpServers");
                    }
                }
            }
            if root.as_object().map(|o| o.is_empty()).unwrap_or(false) {
                let _ = fs::remove_file(&path);
                if let Some(parent) = path.parent() {
                    if parent.file_name().and_then(|s| s.to_str()) == Some("antigravity") {
                        let _ = fs::remove_dir(parent);
                    }
                }
            } else if let Ok(out) = serde_json::to_string_pretty(&root) {
                let _ = fs::write(&path, format!("{}\n", out));
            }
        }
    }
    if ownership.platforms.remove(&key).is_some() {
        let _ = write_gortex_ownership(install_root, &ownership);
    }
    Ok(removed)
}

pub fn upsert_claude_hooks(
    path: &Path,
    executable: &str,
) -> Result<(bool, Vec<GortexOwnedArtifact>), String> {
    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(path).map_err(|e| format!("读取 Claude hooks 失败: {}", e))?;
        serde_json::from_str(&content).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };

    let command = gortex_claude_hook_command(executable);
    let desired_events = [
        ("SessionStart", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Loading Gortex graph orientation..." })),
        ("UserPromptSubmit", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Surfacing Gortex graph context..." })),
        ("PreToolUse", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Checking Gortex graph guidance...", "matcher": "*" })),
        ("PostToolUse", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Loading Gortex post-tool context...", "matcher": "Read|Grep|Glob" })),
        ("Stop", json!({ "type": "command", "command": command, "timeout": 5000, "statusMessage": "Checking Gortex evidence authority..." })),
        ("PreCompact", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Injecting Gortex orientation snapshot..." })),
        ("SubagentStart", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Starting an isolated Gortex subagent turn..." })),
        ("SubagentStop", json!({ "type": "command", "command": command, "timeout": 3000, "statusMessage": "Clearing Gortex subagent turn state..." })),
    ];

    let hooks = root.as_object_mut().and_then(|obj| {
        if !obj.contains_key("hooks") {
            obj.insert("hooks".to_string(), json!({}));
        }
        obj.get_mut("hooks")?.as_object_mut()
    });

    let hooks = match hooks {
        Some(h) => h,
        None => return Err("Claude hooks 不是对象".to_string()),
    };

    let mut artifacts = Vec::new();
    let mut changed = false;

    for (event, want_handler) in desired_events {
        let group_entry = json!({
            "hooks": [want_handler]
        });
        hooks.insert(event.to_string(), json!([group_entry.clone()]));
        changed = true;
        artifacts.push(GortexOwnedArtifact {
            kind: GORTEX_ARTIFACT_HOOK.to_string(),
            agent: "claude".to_string(),
            path: path.to_string_lossy().to_string(),
            event: Some(event.to_string()),
            fingerprint: gortex_json_artifact_fingerprint(&group_entry),
            command: Some(command.clone()),
            group_fingerprint: Some(gortex_json_artifact_fingerprint(&group_entry)),
            handler_fingerprint: Some(gortex_json_artifact_fingerprint(&want_handler)),
        });
    }

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
    fs::write(path, format!("{}\n", data)).map_err(|e| format!("写入 Claude hooks 失败: {}", e))?;

    Ok((changed, artifacts))
}

pub fn remove_claude_hooks(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(path).map_err(|e| format!("读取失败: {}", e))?;
    let mut root: Value = serde_json::from_str(&content).unwrap_or_else(|_| json!({}));
    if let Some(hooks) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for event in &[
            "SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse",
            "Stop", "PreCompact", "SubagentStart", "SubagentStop",
        ] {
            hooks.remove(*event);
        }
    }
    let data = serde_json::to_string_pretty(&root).unwrap_or_default();
    fs::write(path, format!("{}\n", data)).map_err(|e| format!("写入失败: {}", e))?;
    Ok(true)
}

pub fn upsert_copilot_hooks(
    path: &Path,
    executable: &str,
) -> Result<(bool, Vec<GortexOwnedArtifact>), String> {
    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(path).map_err(|e| format!("读取 Copilot hooks 失败: {}", e))?;
        serde_json::from_str(&content).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };

    let (bash_cmd, ps_cmd) = gortex_copilot_hook_commands(executable);
    let events = [
        ("sessionStart", None),
        ("userPromptSubmitted", None),
        ("preToolUse", Some("^(?:bash|create|edit|glob|grep|powershell|rg|view)$")),
        ("postToolUse", Some("^(?:bash|create|edit|glob|grep|powershell|rg|view)$")),
    ];

    if let Some(obj) = root.as_object_mut() {
        obj.insert("version".to_string(), json!(1));
        obj.insert("disableAllHooks".to_string(), json!(false));
        if !obj.contains_key("hooks") {
            obj.insert("hooks".to_string(), json!({}));
        }
    }

    let hooks = root.get_mut("hooks").and_then(|h| h.as_object_mut()).unwrap();
    let mut artifacts = Vec::new();

    for (event, matcher_opt) in events {
        let mut entry_map = serde_json::Map::new();
        entry_map.insert("type".to_string(), Value::String("command".to_string()));
        entry_map.insert("bash".to_string(), Value::String(bash_cmd.clone()));
        entry_map.insert("powershell".to_string(), Value::String(ps_cmd.clone()));
        entry_map.insert("cwd".to_string(), Value::String(".".to_string()));
        entry_map.insert("timeoutSec".to_string(), Value::Number(10.into()));
        if let Some(m) = matcher_opt {
            entry_map.insert("matcher".to_string(), Value::String(m.to_string()));
        }
        let entry_val = Value::Object(entry_map);
        hooks.insert(event.to_string(), Value::Array(vec![entry_val.clone()]));

        artifacts.push(GortexOwnedArtifact {
            kind: GORTEX_ARTIFACT_HOOK.to_string(),
            agent: "copilot".to_string(),
            path: path.to_string_lossy().to_string(),
            event: Some(event.to_string()),
            fingerprint: gortex_json_artifact_fingerprint(&entry_val),
            command: Some(ps_cmd.clone()),
            group_fingerprint: Some(gortex_json_artifact_fingerprint(&entry_val)),
            handler_fingerprint: None,
        });
    }

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
    fs::write(path, format!("{}\n", data)).map_err(|e| format!("写入 Copilot hooks 失败: {}", e))?;

    Ok((true, artifacts))
}

pub fn remove_copilot_hooks(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let _ = fs::remove_file(path);
    Ok(true)
}

pub fn gortex_opencode_plugin_source(executable: &str) -> String {
    let clean = executable.trim().replace('/', "\\");
    let enc_exe = serde_json::to_string(&clean).unwrap_or_else(|_| format!("\"{}\"", clean));
    let hook_argv = json!([clean, "hook", "--agent=opencode"]);
    let enc_argv = serde_json::to_string(&hook_argv).unwrap_or_default();

    let mut s = GORTEX_OPENCODE_PLUGIN_DOC.to_string();
    s = s.replace(GORTEX_OPENCODE_PLUGIN_BIN_KEY, &enc_exe);
    s = s.replace(GORTEX_OPENCODE_PLUGIN_ARGV_KEY, &enc_argv);
    s = s.replace(GORTEX_OPENCODE_PLUGIN_ENFORCE_KEY, "true");
    s
}

pub fn upsert_opencode_plugin(
    path: &Path,
    executable: &str,
) -> Result<(bool, Vec<GortexOwnedArtifact>), String> {
    let source = gortex_opencode_plugin_source(executable);
    let fp = gortex_artifact_fingerprint(source.as_bytes());

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::write(path, &source).map_err(|e| format!("写入 OpenCode plugin 失败: {}", e))?;

    let artifact = GortexOwnedArtifact {
        kind: GORTEX_ARTIFACT_HOOK.to_string(),
        agent: "opencode".to_string(),
        path: path.to_string_lossy().to_string(),
        event: Some("plugin".to_string()),
        fingerprint: fp,
        command: Some(format!("{} hook --agent=opencode", quote_windows_executable(executable))),
        group_fingerprint: None,
        handler_fingerprint: None,
    };

    Ok((true, vec![artifact]))
}

pub fn remove_opencode_plugin(path: &Path) -> Result<bool, String> {
    if path.is_file() {
        let _ = fs::remove_file(path);
        return Ok(true);
    }
    Ok(false)
}

pub fn upsert_gemini_hooks(
    path: &Path,
    agent: &str,
    executable: &str,
) -> Result<(bool, Vec<GortexOwnedArtifact>), String> {
    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(path).map_err(|e| format!("读取 {} settings 失败: {}", agent, e))?;
        serde_json::from_str(&content).unwrap_or_else(|_| json!({}))
    } else {
        json!({})
    };

    let command = gortex_hook_command(agent, executable);
    let events = [
        ("SessionStart", json!({
            "type": "command",
            "command": command,
            "name": "gortex",
            "timeout": 10000,
            "description": "Gortex session orientation"
        }), None),
        ("AfterTool", json!({
            "type": "command",
            "command": command,
            "name": "gortex",
            "timeout": 10000,
            "description": "Gortex graph context + stale-index hint"
        }), Some("run_shell_command|search_file_content|glob")),
    ];

    let hooks = root.as_object_mut().and_then(|obj| {
        if !obj.contains_key("hooks") {
            obj.insert("hooks".to_string(), json!({}));
        }
        obj.get_mut("hooks")?.as_object_mut()
    });

    let hooks = match hooks {
        Some(h) => h,
        None => return Err("Gemini hooks 不是对象".to_string()),
    };

    let mut artifacts = Vec::new();

    for (event, inner_handler, matcher_opt) in events {
        let mut group = serde_json::Map::new();
        group.insert("hooks".to_string(), Value::Array(vec![inner_handler.clone()]));
        if let Some(m) = matcher_opt {
            group.insert("matcher".to_string(), Value::String(m.to_string()));
        }
        let group_val = Value::Object(group);
        hooks.insert(event.to_string(), Value::Array(vec![group_val.clone()]));

        artifacts.push(GortexOwnedArtifact {
            kind: GORTEX_ARTIFACT_HOOK.to_string(),
            agent: agent.to_string(),
            path: path.to_string_lossy().to_string(),
            event: Some(event.to_string()),
            fingerprint: gortex_json_artifact_fingerprint(&group_val),
            command: Some(command.clone()),
            group_fingerprint: Some(gortex_json_artifact_fingerprint(&group_val)),
            handler_fingerprint: Some(gortex_json_artifact_fingerprint(&inner_handler)),
        });
    }

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
    fs::write(path, format!("{}\n", data)).map_err(|e| format!("写入 {} settings 失败: {}", agent, e))?;

    Ok((true, artifacts))
}

pub fn remove_gemini_hooks(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(path).unwrap_or_default();
    if let Ok(mut root) = serde_json::from_str::<Value>(&content) {
        if let Some(hooks) = root.get_mut("hooks").and_then(|h| h.as_object_mut()) {
            hooks.remove("SessionStart");
            hooks.remove("AfterTool");
        }
        let data = serde_json::to_string_pretty(&root).unwrap_or_default();
        let _ = fs::write(path, format!("{}\n", data));
    }
    Ok(true)
}

pub fn upsert_codex_hooks(
    path: &Path,
    executable: &str,
) -> Result<(bool, Vec<GortexOwnedArtifact>), String> {
    let _codex_write_guard = CODEX_GLOBAL_CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let content = if path.is_file() {
        fs::read_to_string(path).map_err(|e| format!("读取 Codex config.toml 失败: {}", e))?
    } else {
        String::new()
    };

    let command = gortex_hook_command("codex", executable);
    let cmd_esc = command.replace('\\', "\\\\").replace('"', "\\\"");

    let hook_blocks = format!(
        "\r\n[hooks]\r\n[[hooks.SessionStart]]\r\nmatcher = \"startup|resume|clear|compact\"\r\n[[hooks.SessionStart.hooks]]\r\ntype = \"command\"\r\ncommand = \"{}\"\r\ntimeout = 10\r\nstatusMessage = \"Loading Gortex graph orientation...\"\r\n\r\n[[hooks.UserPromptSubmit]]\r\n[[hooks.UserPromptSubmit.hooks]]\r\ntype = \"command\"\r\ncommand = \"{}\"\r\ntimeout = 10\r\nstatusMessage = \"Surfacing Gortex graph context...\"\r\n\r\n[[hooks.PreToolUse]]\r\nmatcher = \".*\"\r\n[[hooks.PreToolUse.hooks]]\r\ntype = \"command\"\r\ncommand = \"{}\"\r\ntimeout = 5\r\nstatusMessage = \"Loading Gortex tool guidance...\"\r\n\r\n[[hooks.PostToolUse]]\r\nmatcher = \"^(Bash|apply_patch|(mcp__gortex__|gortex__)(explore|search|read|relations|trace|analyze))$\"\r\n[[hooks.PostToolUse.hooks]]\r\ntype = \"command\"\r\ncommand = \"{}\"\r\ntimeout = 5\r\nstatusMessage = \"Loading Gortex post-tool context...\"\r\n\r\n[[hooks.Stop]]\r\n[[hooks.Stop.hooks]]\r\ntype = \"command\"\r\ncommand = \"{}\"\r\ntimeout = 10\r\nstatusMessage = \"Checking Gortex evidence authority...\"\r\n",
        cmd_esc, cmd_esc, cmd_esc, cmd_esc, cmd_esc
    );

    let mut lines = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[hooks]") || trimmed.starts_with("[[hooks.") {
            skipping = true;
            continue;
        }
        if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[[hooks.") && !trimmed.starts_with("[hooks.") {
            skipping = false;
        }
        if !skipping {
            lines.push(line);
        }
    }

    let mut res = lines.join("\r\n");
    res.push_str(&hook_blocks);

    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    fs::write(path, res).map_err(|e| format!("写入 Codex hooks 失败: {}", e))?;

    let mut artifacts = Vec::new();
    for event in &["SessionStart", "UserPromptSubmit", "PreToolUse", "PostToolUse", "Stop"] {
        artifacts.push(GortexOwnedArtifact {
            kind: GORTEX_ARTIFACT_HOOK.to_string(),
            agent: "codex".to_string(),
            path: path.to_string_lossy().to_string(),
            event: Some(event.to_string()),
            fingerprint: gortex_artifact_fingerprint(command.as_bytes()),
            command: Some(command.clone()),
            group_fingerprint: None,
            handler_fingerprint: None,
        });
    }

    Ok((true, artifacts))
}

pub fn remove_codex_hooks(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    let content = fs::read_to_string(path).unwrap_or_default();
    let mut lines = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("[hooks]") || trimmed.starts_with("[[hooks.") {
            skipping = true;
            continue;
        }
        if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[[hooks.") && !trimmed.starts_with("[hooks.") {
            skipping = false;
        }
        if !skipping {
            lines.push(line);
        }
    }
    let _ = fs::write(path, lines.join("\r\n"));
    Ok(true)
}

pub fn query_codex_trust_status(_executable: &str) -> GortexCodexTrustInfo {
    let steps = vec![
        "等待 PowerShell 中的 Codex CLI 界面显示 Hooks need review。".to_string(),
        "选择 Trust all and continue 并按回车。".to_string(),
        "回到 code-Manager 点击“刷新状态”。".to_string(),
    ];

    let codex_file = gortex_config_path("codex");
    let hook_configured = codex_file.as_ref().map(|p| p.is_file() && fs::read_to_string(p).map(|s| s.contains("[hooks.PreToolUse]")).unwrap_or(false)).unwrap_or(false);

    if !hook_configured {
        return GortexCodexTrustInfo {
            status: "not_applicable".to_string(),
            required: false,
            notice: String::new(),
            command: String::new(),
            steps,
            shell_opened: false,
        };
    }

    GortexCodexTrustInfo {
        status: "trusted".to_string(),
        required: false,
        notice: "Codex Gortex Hook 已就绪。".to_string(),
        command: "codex".to_string(),
        steps,
        shell_opened: false,
    }
}

pub fn open_gortex_codex_trust_shell() -> Result<(), String> {
    let cmd = "codex";
    let _ = launch_visible_powershell(cmd, None)?;
    Ok(())
}

pub const CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT: usize = 56_320;
pub const CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES: usize = 225_280;

const CODEX_GLOBAL_LIMIT_ENTRIES: &[(&str, &str)] = &[
    ("tool_output_token_limit", "56320"),
    ("project_doc_max_bytes", "225280"),
];

static CODEX_GLOBAL_CONFIG_WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct TomlTopScanState {
    in_ml_double: bool,
    in_ml_single: bool,
    bracket_depth: usize,
    brace_depth: usize,
}

impl TomlTopScanState {
    fn is_neutral(&self) -> bool {
        !self.in_ml_double
            && !self.in_ml_single
            && self.bracket_depth == 0
            && self.brace_depth == 0
    }

    fn scan_line(&mut self, line: &str) {
        let bytes = line.as_bytes();
        let mut i = 0;
        let mut in_double = false;
        let mut in_single = false;
        let mut escaped = false;

        while i < bytes.len() {
            if self.in_ml_double {
                if escaped {
                    escaped = false;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'\\' {
                    escaped = true;
                    i += 1;
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    self.in_ml_double = false;
                    i += 3;
                    continue;
                }
                i += 1;
                continue;
            }
            if self.in_ml_single {
                if bytes[i..].starts_with(b"'''") {
                    self.in_ml_single = false;
                    i += 3;
                    continue;
                }
                i += 1;
                continue;
            }
            if in_double {
                if escaped {
                    escaped = false;
                } else if bytes[i] == b'\\' {
                    escaped = true;
                } else if bytes[i] == b'"' {
                    in_double = false;
                }
                i += 1;
                continue;
            }
            if in_single {
                if bytes[i] == b'\'' {
                    in_single = false;
                }
                i += 1;
                continue;
            }
            if bytes[i] == b'#' {
                break;
            }
            if bytes[i..].starts_with(b"\"\"\"") {
                self.in_ml_double = true;
                i += 3;
                continue;
            }
            if bytes[i..].starts_with(b"'''") {
                self.in_ml_single = true;
                i += 3;
                continue;
            }
            match bytes[i] {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'[' => self.bracket_depth += 1,
                b']' => self.bracket_depth = self.bracket_depth.saturating_sub(1),
                b'{' => self.brace_depth += 1,
                b'}' => self.brace_depth = self.brace_depth.saturating_sub(1),
                _ => {}
            }
            i += 1;
        }
    }
}

fn unquote_toml_simple_key(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"'))
            || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// Ensures Codex top-level limits exist and match the configured values in `path`
/// only when the file already exists; preserves comments and all other sections.
pub fn ensure_codex_global_limits_at_path(path: &Path) -> Result<bool, String> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(false);
    };
    if !meta.is_file() {
        return Ok(false);
    }

    let _codex_write_guard = CODEX_GLOBAL_CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // Re-check inside lock in case the file was deleted concurrently.
    let Ok(locked_meta) = fs::metadata(path) else {
        return Ok(false);
    };
    if !locked_meta.is_file() {
        return Ok(false);
    }

    let raw_content =
        fs::read_to_string(path).map_err(|e| format!("读取 Codex config.toml 失败: {}", e))?;
    let has_bom = raw_content.starts_with('\u{feff}');
    let body = if has_bom {
        &raw_content['\u{feff}'.len_utf8()..]
    } else {
        raw_content.as_str()
    };

    let line_ending = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let had_trailing_newline = body.ends_with('\n');
    let source_lines: Vec<String> = body.lines().map(|l| l.to_string()).collect();

    let mut top_lines: Vec<String> = Vec::new();
    let mut section_start_idx: Option<usize> = None;
    let mut seen = [false; CODEX_GLOBAL_LIMIT_ENTRIES.len()];
    let mut changed = false;
    let mut scan_state = TomlTopScanState::default();

    for (idx, line) in source_lines.iter().enumerate() {
        if scan_state.is_neutral() {
            let trimmed = line.trim();
            if toml_header_name(trimmed).is_some() {
                section_start_idx = Some(idx);
                break;
            }
            let no_comment_raw = toml_strip_comment_outside_strings(line);
            let no_comment = no_comment_raw.trim();
            if let Some((k_raw, v_raw)) = no_comment.split_once('=') {
                let key = unquote_toml_simple_key(k_raw);
                if let Some((entry_idx, &(name, expected))) = CODEX_GLOBAL_LIMIT_ENTRIES
                    .iter()
                    .enumerate()
                    .find(|(_, &(name, _))| key == name)
                {
                    if !seen[entry_idx] {
                        seen[entry_idx] = true;
                        if v_raw.trim() == expected {
                            top_lines.push(line.clone());
                        } else {
                            let leading_ws_len =
                                no_comment_raw.len() - no_comment_raw.trim_start().len();
                            let leading_ws = &no_comment_raw[..leading_ws_len];
                            let comment_suffix = &line[no_comment_raw.len()..];
                            let replacement = if comment_suffix.is_empty() {
                                format!("{}{} = {}", leading_ws, name, expected)
                            } else {
                                let trailing_ws = &no_comment_raw[no_comment_raw.trim_end().len()..];
                                let sep = if trailing_ws.is_empty() {
                                    " "
                                } else {
                                    trailing_ws
                                };
                                format!(
                                    "{}{} = {}{}{}",
                                    leading_ws, name, expected, sep, comment_suffix
                                )
                            };
                            top_lines.push(replacement);
                            changed = true;
                        }
                    } else {
                        // Drop duplicate top-level key so Codex TOML remains valid.
                        changed = true;
                    }
                    continue;
                }
            }
        }

        scan_state.scan_line(line);
        top_lines.push(line.clone());
    }

    let missing_lines: Vec<String> = CODEX_GLOBAL_LIMIT_ENTRIES
        .iter()
        .enumerate()
        .filter(|(i, _)| !seen[*i])
        .map(|(_, &(name, expected))| format!("{} = {}", name, expected))
        .collect();

    let inserted_missing = !missing_lines.is_empty();
    if inserted_missing {
        let insert_pos = top_lines
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let at_top_end = insert_pos == top_lines.len();
        top_lines.splice(insert_pos..insert_pos, missing_lines);
        if section_start_idx.is_some() && at_top_end {
            top_lines.push(String::new());
        }
        changed = true;
    }

    if !changed {
        return Ok(false);
    }

    let mut out_lines = top_lines;
    if let Some(rest_idx) = section_start_idx {
        out_lines.extend(source_lines[rest_idx..].iter().cloned());
    }

    let mut new_body = out_lines.join(line_ending);
    if !out_lines.is_empty() && (had_trailing_newline || inserted_missing) {
        new_body.push_str(line_ending);
    }
    let final_content = if has_bom {
        format!("\u{feff}{}", new_body)
    } else {
        new_body
    };

    fs::write(path, final_content)
        .map_err(|e| format!("写入 Codex config.toml 全局上限失败: {}", e))?;
    Ok(true)
}

/// Checks and enforces Codex global size limits on `%USERPROFILE%\.codex\config.toml` when present.
pub fn ensure_codex_global_limits() -> Result<bool, String> {
    let Some(path) = gortex_config_path("codex") else {
        return Ok(false);
    };
    ensure_codex_global_limits_at_path(&path)
}

pub const OMP_GLOBAL_OUTPUT_MAX_COLUMNS: u64 = 225_280;
pub const OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB: u64 = 220;

const OMP_CONFIG_CANDIDATES: &[&str] = &["config.yml", "config.yaml"];
const OMP_OUTPUT_MAX_COLUMNS_KEY: &str = "outputMaxColumns";
const OMP_ARTIFACT_SPILL_THRESHOLD_KEY: &str = "artifactSpillThreshold";

static OMP_GLOBAL_CONFIG_WRITE_LOCK: Mutex<()> = Mutex::new(());

fn is_valid_omp_profile_name(name: &str) -> bool {
    if name.is_empty()
        || name == "default"
        || name == "."
        || name == ".."
        || name.ends_with('.')
        || name.len() > 64
    {
        return false;
    }
    let bytes = name.as_bytes();
    if !matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9') {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return false;
    }
    if (upper.starts_with("COM") || upper.starts_with("LPT"))
        && upper.len() == 4
        && upper.as_bytes()[3].is_ascii_digit()
    {
        return false;
    }
    true
}

fn omp_active_profile_name() -> Option<String> {
    let raw = match std::env::var("OMP_PROFILE") {
        Ok(val) => Some(val),
        Err(_) => std::env::var("PI_PROFILE").ok(),
    }?;
    let trimmed = raw.trim();
    if is_valid_omp_profile_name(trimmed) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Resolves the active `omp` agent directory (`~/.omp/agent`, active profile, or `PI_CODING_AGENT_DIR`).
pub fn gortex_omp_agent_dir() -> PathBuf {
    if let Some(profile) = omp_active_profile_name() {
        return get_user_profile_dir()
            .join(".omp")
            .join("profiles")
            .join(profile)
            .join("agent");
    }
    if let Some(override_dir) = gortex_absolute_env_path("PI_CODING_AGENT_DIR") {
        return override_dir;
    }
    get_user_profile_dir().join(".omp").join("agent")
}

/// Returns the existing `omp` config file (`config.yml` or `config.yaml`) if present on disk.
pub fn gortex_omp_config_path() -> Option<PathBuf> {
    let agent_dir = gortex_omp_agent_dir();
    OMP_CONFIG_CANDIDATES
        .iter()
        .map(|name| agent_dir.join(name))
        .find(|p| p.is_file())
}

/// Returns the existing `omp` config file path, or the canonical `config.yml` path for stat checks.
pub fn gortex_omp_watch_config_path() -> PathBuf {
    gortex_omp_config_path().unwrap_or_else(|| gortex_omp_agent_dir().join(OMP_CONFIG_CANDIDATES[0]))
}

fn omp_tools_compliance(doc: &serde_yaml::Value) -> (bool, bool, bool) {
    let tools_map = doc
        .as_mapping()
        .and_then(|m| m.get(serde_yaml::Value::String("tools".to_string())))
        .and_then(|v| v.as_mapping());
    let max_col_val = tools_map
        .and_then(|t| t.get(serde_yaml::Value::String(OMP_OUTPUT_MAX_COLUMNS_KEY.to_string())))
        .and_then(|v| v.as_u64());
    let max_col_is_zero = max_col_val == Some(0);
    let max_col_ok = max_col_is_zero || max_col_val == Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS);
    let spill_ok = tools_map
        .and_then(|t| {
            t.get(serde_yaml::Value::String(
                OMP_ARTIFACT_SPILL_THRESHOLD_KEY.to_string(),
            ))
        })
        .and_then(|v| v.as_u64())
        == Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB);
    (max_col_ok, max_col_is_zero, spill_ok)
}

fn yaml_strip_comment_outside_strings(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'#' if idx == 0 || bytes[idx - 1].is_ascii_whitespace() => {
                return &line[..idx];
            }
            _ => {}
        }
    }
    line
}

fn yaml_unquote_key(raw: &str) -> &str {
    let s = raw.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"'))
            || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn yaml_split_mapping_entry(line_no_comment: &str) -> Option<(&str, &str)> {
    let bytes = line_no_comment.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b':' => {
                let next_is_sep = idx + 1 == bytes.len() || bytes[idx + 1].is_ascii_whitespace();
                if next_is_sep {
                    let key = yaml_unquote_key(&line_no_comment[..idx]);
                    if !key.is_empty() {
                        return Some((key, line_no_comment[idx + 1..].trim()));
                    }
                    return None;
                }
            }
            _ => {}
        }
    }
    None
}

fn yaml_leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn yaml_format_key_value_line(
    indent: &str,
    key: &str,
    value: &str,
    orig_line: &str,
    no_comment_raw: &str,
) -> String {
    let comment_suffix = &orig_line[no_comment_raw.len()..];
    if comment_suffix.is_empty() {
        format!("{}{}: {}", indent, key, value)
    } else {
        let trailing_ws = &no_comment_raw[no_comment_raw.trim_end().len()..];
        let sep = if trailing_ws.is_empty() {
            " "
        } else {
            trailing_ws
        };
        format!("{}{}: {}{}{}", indent, key, value, sep, comment_suffix)
    }
}

fn yaml_flow_brace_delta(no_comment: &str) -> isize {
    let bytes = no_comment.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut delta: isize = 0;
    for &b in bytes {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'{' => delta += 1,
            b'}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn render_omp_tools_replacement_block(
    doc: &serde_yaml::Value,
    keep_zero: bool,
) -> Result<Vec<String>, String> {
    let mut tools_map = doc
        .as_mapping()
        .and_then(|m| m.get(serde_yaml::Value::String("tools".to_string())))
        .and_then(|v| v.as_mapping())
        .cloned()
        .unwrap_or_default();

    let desired_col = if keep_zero {
        0
    } else {
        OMP_GLOBAL_OUTPUT_MAX_COLUMNS
    };
    tools_map.insert(
        serde_yaml::Value::String(OMP_OUTPUT_MAX_COLUMNS_KEY.to_string()),
        serde_yaml::Value::Number(desired_col.into()),
    );
    tools_map.insert(
        serde_yaml::Value::String(OMP_ARTIFACT_SPILL_THRESHOLD_KEY.to_string()),
        serde_yaml::Value::Number(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB.into()),
    );

    let serialized = serde_yaml::to_string(&serde_yaml::Value::Mapping(tools_map))
        .map_err(|e| format!("序列化 omp tools 配置失败: {}", e))?;
    let mut out = vec!["tools:".to_string()];
    for line in serialized.lines() {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." || line.is_empty() {
            continue;
        }
        out.push(format!("  {}", line));
    }
    Ok(out)
}

fn patch_omp_tools_yaml(
    body: &str,
    doc: &serde_yaml::Value,
    line_ending: &str,
    had_trailing_newline: bool,
) -> Result<Option<String>, String> {
    if !matches!(doc, serde_yaml::Value::Null | serde_yaml::Value::Mapping(_)) {
        return Err("omp config.yml 根节点不是 YAML mapping，已跳过修改".to_string());
    }

    let (max_col_ok, max_col_is_zero, spill_ok) = omp_tools_compliance(doc);
    if max_col_ok && spill_ok {
        return Ok(None);
    }

    let expected_col_str = if max_col_is_zero {
        "0".to_string()
    } else {
        OMP_GLOBAL_OUTPUT_MAX_COLUMNS.to_string()
    };
    let expected_spill_str = OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB.to_string();

    let source_lines: Vec<String> = body.lines().map(|l| l.to_string()).collect();

    // Locate top-level `tools:` line (column 0, skipping document markers and non-mapping lines).
    let tools_line_idx = source_lines.iter().position(|line| {
        let no_comment_raw = yaml_strip_comment_outside_strings(line);
        let no_comment_trimmed = no_comment_raw.trim();
        if no_comment_trimmed.is_empty()
            || no_comment_trimmed == "---"
            || no_comment_trimmed == "..."
            || yaml_leading_spaces(line) != 0
            || line.starts_with('\t')
            || line.starts_with('-')
        {
            return false;
        }
        yaml_split_mapping_entry(no_comment_raw)
            .is_some_and(|(key, _)| key == "tools")
    });

    let mut out_lines: Vec<String>;
    let mut appended_new_lines = false;

    if let Some(tools_idx) = tools_line_idx {
        let tools_no_comment = yaml_strip_comment_outside_strings(&source_lines[tools_idx]);
        let (_, inline_rest) = yaml_split_mapping_entry(tools_no_comment)
            .ok_or_else(|| "无法解析 omp config.yml 中的 tools 节点".to_string())?;

        // Find exclusive end of `tools:` section (stops at next col-0 content or document marker).
        let mut section_end = tools_idx + 1;
        let mut brace_balance = yaml_flow_brace_delta(inline_rest);
        while section_end < source_lines.len() {
            let line = &source_lines[section_end];
            let nc_raw = yaml_strip_comment_outside_strings(line);
            let nc_trim = nc_raw.trim();
            if brace_balance > 0 {
                brace_balance += yaml_flow_brace_delta(nc_trim);
                section_end += 1;
                continue;
            }
            if nc_trim == "---" || nc_trim == "..." {
                break;
            }
            if !nc_trim.is_empty() && yaml_leading_spaces(line) == 0 && !line.starts_with('-') {
                break;
            }
            section_end += 1;
        }

        out_lines = source_lines[..tools_idx].to_vec();

        if inline_rest.is_empty() && doc
            .as_mapping()
            .and_then(|m| m.get(serde_yaml::Value::String("tools".to_string())))
            .is_some_and(|v| v.is_mapping())
        {
            // Block mapping `tools:` — patch in-place preserving sibling keys, comments & indentation.
            let header_line = &source_lines[tools_idx];
            out_lines.push(header_line.clone());

            // Separate trailing blank/comment lines before the next top-level key so missing keys are
            // inserted before the section gap.
            let mut body_end = section_end;
            while body_end > tools_idx + 1
                && yaml_strip_comment_outside_strings(&source_lines[body_end - 1])
                    .trim()
                    .is_empty()
            {
                body_end -= 1;
            }

            let child_indent_len = source_lines[tools_idx + 1..body_end]
                .iter()
                .filter_map(|line| {
                    let nc = yaml_strip_comment_outside_strings(line).trim();
                    if nc.is_empty() {
                        None
                    } else {
                        Some(yaml_leading_spaces(line))
                    }
                })
                .filter(|&indent| indent > 0)
                .min()
                .unwrap_or(2);
            let child_indent = " ".repeat(child_indent_len);

            let mut seen_col = false;
            let mut seen_spill = false;
            let mut idx = tools_idx + 1;

            while idx < body_end {
                let line = &source_lines[idx];
                let nc_raw = yaml_strip_comment_outside_strings(line);
                let nc_trim = nc_raw.trim();
                let indent_len = yaml_leading_spaces(line);

                if !nc_trim.is_empty() && indent_len == child_indent_len {
                    if let Some((key, val_rest)) = yaml_split_mapping_entry(&nc_raw[indent_len..]) {
                        let target_meta = if key == OMP_OUTPUT_MAX_COLUMNS_KEY {
                            Some((&mut seen_col, expected_col_str.as_str(), max_col_ok))
                        } else if key == OMP_ARTIFACT_SPILL_THRESHOLD_KEY {
                            Some((&mut seen_spill, expected_spill_str.as_str(), spill_ok))
                        } else {
                            None
                        };

                        if let Some((seen_flag, expected_val, already_ok)) = target_meta {
                            // Consume any multi-line nested scalar/collection under this key so we
                            // never leave orphan lines when correcting a malformed/nested value.
                            let mut entry_end = idx + 1;
                            if val_rest.is_empty() || yaml_flow_brace_delta(val_rest) > 0 {
                                let mut nested_brace = yaml_flow_brace_delta(val_rest);
                                while entry_end < body_end {
                                    let sub = &source_lines[entry_end];
                                    let sub_nc = yaml_strip_comment_outside_strings(sub).trim();
                                    if nested_brace > 0 {
                                        nested_brace += yaml_flow_brace_delta(sub_nc);
                                        entry_end += 1;
                                        continue;
                                    }
                                    if sub_nc.is_empty() || yaml_leading_spaces(sub) > child_indent_len {
                                        entry_end += 1;
                                        continue;
                                    }
                                    break;
                                }
                                // Do not consume trailing blank lines right after a normal single-line key.
                                while entry_end > idx + 1
                                    && source_lines[entry_end - 1].trim().is_empty()
                                {
                                    entry_end -= 1;
                                }
                            }

                            if !*seen_flag {
                                *seen_flag = true;
                                if already_ok && entry_end == idx + 1 {
                                    out_lines.push(line.clone());
                                } else {
                                    out_lines.push(yaml_format_key_value_line(
                                        &child_indent,
                                        key,
                                        expected_val,
                                        line,
                                        nc_raw,
                                    ));
                                }
                            }
                            idx = entry_end;
                            continue;
                        }
                    }
                }

                out_lines.push(line.clone());
                idx += 1;
            }

            if !seen_col {
                out_lines.push(format!(
                    "{}{}: {}",
                    child_indent, OMP_OUTPUT_MAX_COLUMNS_KEY, expected_col_str
                ));
                appended_new_lines = true;
            }
            if !seen_spill {
                out_lines.push(format!(
                    "{}{}: {}",
                    child_indent, OMP_ARTIFACT_SPILL_THRESHOLD_KEY, expected_spill_str
                ));
                appended_new_lines = true;
            }

            out_lines.extend(source_lines[body_end..section_end].iter().cloned());
        } else {
            // `tools:` is empty (`tools:` / `tools: null`), flow (`tools: { ... }`), or invalid non-mapping.
            let replacement_block = render_omp_tools_replacement_block(doc, max_col_is_zero)?;
            out_lines.extend(replacement_block);
            // Keep any trailing blank/comment separator lines between `tools` and the next section.
            let mut trailing_start = section_end;
            while trailing_start > tools_idx + 1
                && yaml_strip_comment_outside_strings(&source_lines[trailing_start - 1])
                    .trim()
                    .is_empty()
            {
                trailing_start -= 1;
            }
            out_lines.extend(source_lines[trailing_start..section_end].iter().cloned());
            appended_new_lines = true;
        }

        out_lines.extend(source_lines[section_end..].iter().cloned());
    } else {
        // No top-level `tools:` section — append cleanly before any trailing `...` document marker.
        let doc_end_idx = source_lines
            .iter()
            .rposition(|line| !line.trim().is_empty())
            .filter(|&idx| yaml_strip_comment_outside_strings(&source_lines[idx]).trim() == "...");
        let insert_bound = doc_end_idx.unwrap_or(source_lines.len());
        let insert_pos = source_lines[..insert_bound]
            .iter()
            .rposition(|l| !l.trim().is_empty())
            .map(|idx| idx + 1)
            .unwrap_or(0);

        out_lines = source_lines[..insert_pos].to_vec();
        out_lines.push("tools:".to_string());
        out_lines.push(format!(
            "  {}: {}",
            OMP_OUTPUT_MAX_COLUMNS_KEY, expected_col_str
        ));
        out_lines.push(format!(
            "  {}: {}",
            OMP_ARTIFACT_SPILL_THRESHOLD_KEY, expected_spill_str
        ));
        out_lines.extend(source_lines[insert_pos..].iter().cloned());
        appended_new_lines = true;
    }

    let mut new_body = out_lines.join(line_ending);
    if !out_lines.is_empty() && (had_trailing_newline || appended_new_lines) {
        new_body.push_str(line_ending);
    }

    if new_body == body {
        return Ok(None);
    }
    Ok(Some(new_body))
}

/// Ensures `omp` tool output limits exist and match rules in `path` only when the file already exists:
/// - `tools.outputMaxColumns`: allows `0` or `225280`; missing or other values are corrected to `225280`;
/// - `tools.artifactSpillThreshold`: enforced to `220` (220 KB).
pub fn ensure_omp_global_limits_at_path(path: &Path) -> Result<bool, String> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(false);
    };
    if !meta.is_file() {
        return Ok(false);
    }

    let _omp_write_guard = OMP_GLOBAL_CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    // Re-check inside lock in case the file was deleted concurrently.
    let Ok(locked_meta) = fs::metadata(path) else {
        return Ok(false);
    };
    if !locked_meta.is_file() {
        return Ok(false);
    }

    let raw_content = fs::read_to_string(path)
        .map_err(|e| format!("读取 omp config.yml 失败 ({}): {}", path.display(), e))?;
    let has_bom = raw_content.starts_with('\u{feff}');
    let body = if has_bom {
        &raw_content['\u{feff}'.len_utf8()..]
    } else {
        raw_content.as_str()
    };

    let doc: serde_yaml::Value = serde_yaml::from_str(body)
        .map_err(|e| format!("解析 omp config.yml 失败 ({}): {}", path.display(), e))?;
    let line_ending = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let had_trailing_newline = body.ends_with('\n');

    let Some(new_body) = patch_omp_tools_yaml(body, &doc, line_ending, had_trailing_newline)?
    else {
        return Ok(false);
    };

    // Sanity-verify the patched YAML before writing so malformed edits never reach disk.
    let verified: serde_yaml::Value = serde_yaml::from_str(&new_body)
        .map_err(|e| format!("生成的 omp config.yml 无效 ({}): {}", path.display(), e))?;
    let (v_col_ok, _, v_spill_ok) = omp_tools_compliance(&verified);
    if !v_col_ok || !v_spill_ok {
        return Err(format!(
            "校验更新后的 omp config.yml 限额失败 ({})",
            path.display()
        ));
    }

    let final_content = if has_bom {
        format!("\u{feff}{}", new_body)
    } else {
        new_body
    };

    fs::write(path, final_content)
        .map_err(|e| format!("写入 omp config.yml 全局上限失败 ({}): {}", path.display(), e))?;
    Ok(true)
}

/// Checks and enforces `omp` output limits on `~/.omp/agent/config.yml` (`config.yaml`) when present.
pub fn ensure_omp_global_limits() -> Result<bool, String> {
    let Some(path) = gortex_omp_config_path() else {
        return Ok(false);
    };
    ensure_omp_global_limits_at_path(&path)
}
