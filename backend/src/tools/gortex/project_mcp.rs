use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::integrations::{
    codex_toml_entry_matches_expected, extract_codex_gortex_section, gortex_agent_available,
    gortex_all_project_rule_files, gortex_builtin_prompt_body_for_docs,
    gortex_cursor_frontmatter_info, gortex_cursor_rule_path, gortex_embedded_prompt_docs,
    gortex_legacy_project_rule_files, gortex_marked_block, gortex_prompt_block,
    join_codex_toml_with_block, normalize_gortex_line_endings,
    parse_codex_gortex_section_to_json, parse_jsonc_value, prompt_block_matches_head_tail,
    remove_gortex_prompt, render_codex_toml_block,
    upsert_gortex_cursor_prompt, GORTEX_AGENTS,
    GORTEX_REQUIRED_PROMPT_FILE,
};
use super::prompt_language::{
    all_prompt_doc_filenames, current_prompt_language, doc_enabled_by_key, prompt_doc_filename,
    prompt_doc_key_from_name, PROMPT_DOC_KEYS,
};
use super::ownership::{
    gortex_artifact_fingerprint, gortex_delete_project_mcp_record,
    gortex_delete_project_prompt_record_for_path, gortex_delete_project_prompt_records,
    gortex_json_artifact_fingerprint, gortex_mcp_entry_looks_managed,
    gortex_mcp_registration_allowed, gortex_opencode_entry_looks_managed,
    gortex_project_mcp_key, gortex_project_mcp_record, gortex_project_prompt_record,
    read_gortex_ownership, write_gortex_ownership,
};
use super::types::GortexOwnedMCP;
use crate::common::windows::clean_path_str;

pub const GORTEX_PROJECT_MCP_AGENTS: &[&str] = &[
    "codex",
    "claude",
    "cursor",
    "copilot",
    "opencode",
    "gemini",
];

pub const GORTEX_GIT_EXCLUDE_START: &str = "# code-manager:gortex:exclude:start";
pub const GORTEX_GIT_EXCLUDE_END: &str = "# code-manager:gortex:exclude:end";

pub fn gortex_project_mcp_config_path(agent: &str, project: &str) -> Option<PathBuf> {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    match agent {
        "codex" => Some(p.join(".codex").join("config.toml")),
        "claude" => Some(p.join(".mcp.json")),
        "cursor" => Some(p.join(".cursor").join("mcp.json")),
        "copilot" => Some(p.join(".github").join("mcp.json")),
        "vscode" => Some(p.join(".vscode").join("mcp.json")),
        "opencode" => Some(p.join("opencode.json")),
        // Antigravity IDE does not load per-project `.agents/mcp_config.json`; it uses the global config + gortex-bridge.
        "antigravity" => None,
        "gemini" => Some(p.join(".gemini").join("settings.json")),
        _ => None,
    }
}

pub fn gortex_project_mcp_uses_cwd(agent: &str) -> bool {
    matches!(agent, "codex" | "opencode" | "gemini")
}

pub fn gortex_project_mcp_entry(agent: &str, executable: &str, project: &str, install_root: &Path) -> Value {
    let clean_project = clean_path_str(project);
    let clean_exe = clean_path_str(executable);
    let (bridge_exe, mut bridge_args) =
        crate::tools::gortex::integrations::gortex_bridge_command_args(agent, &clean_exe);
    bridge_args.push("--cwd".to_string());
    bridge_args.push(clean_project.clone());

    if agent == "opencode" {
        let mut cmd_arr = vec![Value::String(bridge_exe)];
        cmd_arr.extend(bridge_args.into_iter().map(Value::String));

        let mut map = serde_json::Map::new();
        map.insert("type".to_string(), Value::String("local".to_string()));
        map.insert("command".to_string(), Value::Array(cmd_arr));
        map.insert("cwd".to_string(), Value::String(clean_project));
        map.insert("enabled".to_string(), Value::Bool(true));
        map.insert("environment".to_string(), Value::Object(crate::tools::gortex::integrations::gortex_mcp_env(install_root)));
        return Value::Object(map);
    }

    let mut map = serde_json::Map::new();
    map.insert("command".to_string(), Value::String(bridge_exe));
    map.insert(
        "args".to_string(),
        Value::Array(bridge_args.into_iter().map(Value::String).collect()),
    );
    map.insert("cwd".to_string(), Value::String(clean_project.clone()));
    let mut env = crate::tools::gortex::integrations::gortex_mcp_env(install_root);
    env.insert("WORKSPACE".to_string(), Value::String(clean_project));
    map.insert("env".to_string(), Value::Object(env));

    if agent == "copilot" {
        map.insert("type".to_string(), Value::String("local".to_string()));
    }
    if agent == "vscode" {
        map.insert("type".to_string(), Value::String("stdio".to_string()));
    }
    if agent == "codex" {
        map.insert("startup_timeout_sec".to_string(), Value::Number(90.into()));
    }

    entry_apply_cwd(agent, map)
}

fn entry_apply_cwd(agent: &str, mut map: serde_json::Map<String, Value>) -> Value {
    if !gortex_project_mcp_uses_cwd(agent) {
        map.remove("cwd");
    }
    Value::Object(map)
}

fn cleanup_empty_project_mcp_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        let name = parent.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(name, ".codex" | ".cursor" | ".github" | ".gemini" | ".vscode") {
            let _ = fs::remove_dir(parent);
        }
    }
}

pub fn update_project_json_mcp_config_owned(
    agent: &str,
    project: &str,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let project_clean = clean_path_str(project);
    let project = &project_clean;
    let exe_clean = clean_path_str(executable);
    let executable = &exe_clean;

    let path = match gortex_project_mcp_config_path(agent, project) {
        Some(p) => p,
        None => return Ok(false),
    };

    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(&path).map_err(|e| format!("读取项目 {} 配置失败: {}", agent, e))?;
        parse_jsonc_value(&content)
            .map_err(|e| format!("解析项目 {} 配置失败（已中止写入以保护原有配置）: {}", agent, e))?
    } else {
        json!({})
    };

    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_project_mcp_key(agent, project);
    let server_root_key = if agent == "vscode" { "servers" } else { "mcpServers" };

    let servers = root.as_object_mut().and_then(|obj| {
        if !obj.contains_key(server_root_key) {
            obj.insert(server_root_key.to_string(), json!({}));
        }
        obj.get_mut(server_root_key)?.as_object_mut()
    });

    let servers = match servers {
        Some(s) => s,
        None => return Err(format!("{} 项目配置中的 {} 不是对象", agent, server_root_key)),
    };

    let exists = servers.contains_key("gortex");
    let existing = servers.get("gortex").cloned().unwrap_or(Value::Null);

    if remove {
        if !exists {
            gortex_delete_project_mcp_record(&mut ownership, agent, project);
            let _ = write_gortex_ownership(install_root, &ownership);
            return Ok(false);
        }
        let record = ownership.project_mcp.get(&key).cloned().unwrap_or_default();
        if (record.fingerprint.is_empty() || record.fingerprint != gortex_json_artifact_fingerprint(&existing))
            && !gortex_mcp_entry_looks_managed(&existing)
        {
            return Err(format!("{} 项目级 gortex MCP 已被用户修改，已保留", agent));
        }
        servers.remove("gortex");
        gortex_delete_project_mcp_record(&mut ownership, agent, project);
    } else {
        let entry = gortex_project_mcp_entry(agent, executable, project, install_root);
        if exists {
            let record = ownership.project_mcp.get(&key).cloned().unwrap_or_default();
            let owned = GortexOwnedMCP {
                fingerprint: record.fingerprint,
            };
            if !gortex_mcp_registration_allowed(&existing, &entry, &owned) {
                return Err(format!("{} 项目配置中已存在用户自定义的 gortex MCP，已保留", agent));
            }
        }
        servers.insert("gortex".to_string(), entry.clone());
        gortex_project_mcp_record(&mut ownership, agent, project, &path.to_string_lossy(), &entry);
    }

    if servers.is_empty() {
        if let Some(obj) = root.as_object_mut() {
            obj.remove(server_root_key);
        }
    }

    if remove && root.as_object().map(|o| o.is_empty()).unwrap_or(false) {
        if path.is_file() {
            let _ = fs::remove_file(&path);
            cleanup_empty_project_mcp_parent_dir(&path);
        }
    } else {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
        fs::write(&path, format!("{}\n", data)).map_err(|e| format!("写入项目 {} 失败: {}", path.display(), e))?;
    }
    write_gortex_ownership(install_root, &ownership)?;

    Ok(true)
}

pub fn update_project_opencode_mcp_config_owned(
    project: &str,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let project_clean = clean_path_str(project);
    let project = &project_clean;
    let exe_clean = clean_path_str(executable);
    let executable = &exe_clean;

    let path = match gortex_project_mcp_config_path("opencode", project) {
        Some(p) => p,
        None => return Ok(false),
    };

    let mut root: Value = if path.is_file() {
        let content = fs::read_to_string(&path).map_err(|e| format!("读取 OpenCode 项目配置失败: {}", e))?;
        parse_jsonc_value(&content)
            .map_err(|e| format!("解析 OpenCode 项目配置失败（已中止写入以保护原有配置）: {}", e))?
    } else {
        json!({})
    };

    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_project_mcp_key("opencode", project);

    let servers = root.as_object_mut().and_then(|obj| {
        if !obj.contains_key("mcp") {
            obj.insert("mcp".to_string(), json!({}));
        }
        obj.get_mut("mcp")?.as_object_mut()
    });

    let servers = match servers {
        Some(s) => s,
        None => return Err("OpenCode 项目配置中的 mcp 不是对象".to_string()),
    };

    let exists = servers.contains_key("gortex");
    let existing = servers.get("gortex").cloned().unwrap_or(Value::Null);

    if remove {
        if !exists {
            gortex_delete_project_mcp_record(&mut ownership, "opencode", project);
            let _ = write_gortex_ownership(install_root, &ownership);
            return Ok(false);
        }
        let record = ownership.project_mcp.get(&key).cloned().unwrap_or_default();
        if (record.fingerprint.is_empty() || record.fingerprint != gortex_json_artifact_fingerprint(&existing))
            && !gortex_opencode_entry_looks_managed(&existing)
        {
            return Err("OpenCode 项目级 gortex MCP 已被用户修改，已保留".to_string());
        }
        servers.remove("gortex");
        gortex_delete_project_mcp_record(&mut ownership, "opencode", project);
    } else {
        let entry = gortex_project_mcp_entry("opencode", executable, project, install_root);
        if exists {
            let record = ownership.project_mcp.get(&key).cloned().unwrap_or_default();
            let existing_fp = gortex_json_artifact_fingerprint(&existing);
            let desired_fp = gortex_json_artifact_fingerprint(&entry);
            let ownership_ok = existing_fp == desired_fp
                || (!record.fingerprint.is_empty() && record.fingerprint == existing_fp)
                || gortex_opencode_entry_looks_managed(&existing);
            if !ownership_ok {
                return Err("OpenCode 项目配置中已存在用户自定义的 gortex MCP，已保留".to_string());
            }
        }
        servers.insert("gortex".to_string(), entry.clone());
        gortex_project_mcp_record(&mut ownership, "opencode", project, &path.to_string_lossy(), &entry);
    }

    if servers.is_empty() {
        if let Some(obj) = root.as_object_mut() {
            obj.remove("mcp");
        }
    }

    if remove && root.as_object().map(|o| o.is_empty()).unwrap_or(false) {
        if path.is_file() {
            let _ = fs::remove_file(&path);
        }
    } else {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        let data = serde_json::to_string_pretty(&root).map_err(|e| format!("序列化失败: {}", e))?;
        fs::write(&path, format!("{}\n", data)).map_err(|e| format!("写入 OpenCode 项目配置失败: {}", e))?;
    }
    write_gortex_ownership(install_root, &ownership)?;

    Ok(true)
}

pub fn update_project_codex_mcp_config_owned(
    project: &str,
    executable: &str,
    install_root: &Path,
    remove: bool,
) -> Result<bool, String> {
    let project_clean = clean_path_str(project);
    let project = &project_clean;
    let exe_clean = clean_path_str(executable);
    let executable = &exe_clean;

    let path = match gortex_project_mcp_config_path("codex", project) {
        Some(p) => p,
        None => return Ok(false),
    };

    let content = if path.is_file() {
        fs::read_to_string(&path).map_err(|e| format!("读取 Codex 项目 config.toml 失败: {}", e))?
    } else {
        String::new()
    };

    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_project_mcp_key("codex", project);
    let owned_fp = ownership
        .project_mcp
        .get(&key)
        .map(|r| r.fingerprint.clone())
        .unwrap_or_default();

    let entry = gortex_project_mcp_entry("codex", executable, project, install_root);
    let (existing_block, remaining) = extract_codex_gortex_section(&content);

    if remove {
        if existing_block.is_none() {
            gortex_delete_project_mcp_record(&mut ownership, "codex", project);
            let _ = write_gortex_ownership(install_root, &ownership);
            return Ok(false);
        }
        if codex_toml_entry_matches_expected(existing_block.as_deref(), &owned_fp, true, &entry).is_err() {
            return Err("Codex 项目级 gortex MCP 已被用户修改，已保留".to_string());
        }

        let new_content = join_codex_toml_with_block(&remaining, None);
        if new_content.trim().is_empty() {
            if path.is_file() {
                let _ = fs::remove_file(&path);
                cleanup_empty_project_mcp_parent_dir(&path);
            }
        } else {
            if let Some(p) = path.parent() {
                let _ = fs::create_dir_all(p);
            }
            fs::write(&path, new_content).map_err(|e| format!("写入 Codex 项目 config.toml 失败: {}", e))?;
        }
        gortex_delete_project_mcp_record(&mut ownership, "codex", project);
    } else {
        if codex_toml_entry_matches_expected(existing_block.as_deref(), &owned_fp, false, &entry).is_err() {
            return Err("Codex 项目配置中已存在用户自定义的 gortex MCP，已保留".to_string());
        }
        let toml_block = render_codex_toml_block(&entry)?;
        let new_content = join_codex_toml_with_block(&remaining, Some(&toml_block));

        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        fs::write(&path, new_content).map_err(|e| format!("写入 Codex 项目 config.toml 失败: {}", e))?;
        gortex_project_mcp_record(&mut ownership, "codex", project, &path.to_string_lossy(), &entry);
    }

    write_gortex_ownership(install_root, &ownership)?;
    Ok(true)
}

pub fn cleanup_legacy_project_antigravity_mcp(
    project: &str,
    install_root: &Path,
) -> Result<bool, String> {
    let project_clean = clean_path_str(project);
    if project_clean.is_empty() {
        return Ok(false);
    }

    let legacy_path = Path::new(&project_clean).join(".agents").join("mcp_config.json");
    let mut ownership = read_gortex_ownership(install_root)?;
    let key = gortex_project_mcp_key("antigravity", &project_clean);
    let owned_record = ownership.project_mcp.get(&key).cloned();

    if !legacy_path.is_file() {
        if owned_record.is_some() {
            gortex_delete_project_mcp_record(&mut ownership, "antigravity", &project_clean);
            let _ = write_gortex_ownership(install_root, &ownership);
        }
        return Ok(false);
    }

    let content = fs::read_to_string(&legacy_path)
        .map_err(|e| format!("读取旧版 Antigravity 项目 MCP 配置失败: {}", e))?;
    let mut root: Value = match parse_jsonc_value(&content) {
        Ok(v) => v,
        Err(_) => {
            gortex_delete_project_mcp_record(&mut ownership, "antigravity", &project_clean);
            let _ = write_gortex_ownership(install_root, &ownership);
            return Ok(false);
        }
    };

    let existing = root
        .get("mcpServers")
        .and_then(|s| s.get("gortex"))
        .cloned()
        .unwrap_or(Value::Null);
    if existing.is_null() {
        if owned_record.is_some() {
            gortex_delete_project_mcp_record(&mut ownership, "antigravity", &project_clean);
            let _ = write_gortex_ownership(install_root, &ownership);
        }
        return Ok(false);
    }

    let is_managed = owned_record
        .as_ref()
        .map(|rec| {
            !rec.fingerprint.is_empty()
                && rec.fingerprint == gortex_json_artifact_fingerprint(&existing)
        })
        .unwrap_or(false)
        || gortex_mcp_entry_looks_managed(&existing);
    if !is_managed {
        return Ok(false);
    }

    if let Some(servers) = root.get_mut("mcpServers").and_then(|s| s.as_object_mut()) {
        servers.remove("gortex");
        if servers.is_empty() {
            if let Some(obj) = root.as_object_mut() {
                obj.remove("mcpServers");
            }
        }
    }

    if root.as_object().map(|o| o.is_empty()).unwrap_or(false) {
        let _ = fs::remove_file(&legacy_path);
        if let Some(parent) = legacy_path.parent() {
            if parent.file_name().and_then(|s| s.to_str()) == Some(".agents") {
                let _ = fs::remove_dir(parent);
            }
        }
    } else if let Ok(data) = serde_json::to_string_pretty(&root) {
        let _ = fs::write(&legacy_path, format!("{}\n", data));
    }

    gortex_delete_project_mcp_record(&mut ownership, "antigravity", &project_clean);
    let _ = write_gortex_ownership(install_root, &ownership);
    Ok(true)
}

pub fn gortex_register_project_mcp_for_single_agent(
    project: &str,
    agent: &str,
    executable: &str,
    install_root: &Path,
    available: Option<&BTreeMap<String, bool>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let p = Path::new(project);
    if !p.is_dir() {
        return vec![format!("项目级 MCP: 项目目录不存在，已跳过 {}", project)];
    }

    if agent == "antigravity" {
        if let Err(e) = cleanup_legacy_project_antigravity_mcp(project, install_root) {
            warnings.push(format!("antigravity 清理旧项目 MCP: {}", e));
        }
        return warnings;
    }

    if !GORTEX_PROJECT_MCP_AGENTS.contains(&agent) {
        return warnings;
    }

    let is_avail = available
        .and_then(|a| a.get(agent).copied())
        .unwrap_or(true);
    if !is_avail {
        warnings.extend(gortex_remove_project_mcp_for_single_agent(
            executable,
            project,
            agent,
            install_root,
        ));
        return warnings;
    }

    let res = match agent {
        "codex" => update_project_codex_mcp_config_owned(project, executable, install_root, false),
        "opencode" => update_project_opencode_mcp_config_owned(project, executable, install_root, false),
        _ => update_project_json_mcp_config_owned(agent, project, executable, install_root, false),
    };
    if let Err(e) = res {
        warnings.push(format!("{} 项目级 MCP: {}", agent, e));
    }
    warnings
}

pub fn gortex_remove_project_mcp_for_single_agent(
    executable: &str,
    project: &str,
    agent: &str,
    install_root: &Path,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if agent == "antigravity" {
        if let Err(e) = cleanup_legacy_project_antigravity_mcp(project, install_root) {
            warnings.push(format!("antigravity 项目级 MCP: {}", e));
        }
        return warnings;
    }
    if !GORTEX_PROJECT_MCP_AGENTS.contains(&agent) && agent != "vscode" {
        return warnings;
    }
    let res = match agent {
        "codex" => update_project_codex_mcp_config_owned(project, executable, install_root, true),
        "opencode" => update_project_opencode_mcp_config_owned(project, executable, install_root, true),
        _ => update_project_json_mcp_config_owned(agent, project, executable, install_root, true),
    };
    if let Err(e) = res {
        warnings.push(format!("{} 项目级 MCP: {}", agent, e));
    }
    warnings
}

pub fn gortex_register_project_mcp_for_project(
    project: &str,
    executable: &str,
    install_root: &Path,
    available: Option<&BTreeMap<String, bool>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let p = Path::new(project);
    if !p.is_dir() {
        return vec![format!("项目级 MCP: 项目目录不存在，已跳过 {}", project)];
    }

    for agent in GORTEX_PROJECT_MCP_AGENTS {
        warnings.extend(gortex_register_project_mcp_for_single_agent(
            project,
            agent,
            executable,
            install_root,
            available,
        ));
    }
    for legacy_agent in ["antigravity", "vscode"] {
        warnings.extend(gortex_remove_project_mcp_for_single_agent(
            executable,
            project,
            legacy_agent,
            install_root,
        ));
    }
    warnings
}

pub fn gortex_remove_project_mcp(
    executable: &str,
    project: &str,
    install_root: &Path,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for agent in GORTEX_PROJECT_MCP_AGENTS {
        warnings.extend(gortex_remove_project_mcp_for_single_agent(
            executable,
            project,
            agent,
            install_root,
        ));
    }
    for extra in GORTEX_AGENTS {
        if !GORTEX_PROJECT_MCP_AGENTS.contains(extra) {
            warnings.extend(gortex_remove_project_mcp_for_single_agent(
                executable,
                project,
                extra,
                install_root,
            ));
        }
    }
    warnings.extend(gortex_remove_project_mcp_for_single_agent(
        executable,
        project,
        "vscode",
        install_root,
    ));
    warnings
}

pub fn gortex_project_mcp_projects_from_ownership(ownership: &super::types::GortexMCPOwnership) -> Vec<String> {
    let mut projects = Vec::new();
    for record in ownership.project_mcp.values() {
        let clean = clean_path_str(&record.project);
        if !clean.is_empty() {
            projects.push(clean);
        }
    }
    projects.sort();
    projects.dedup();
    projects
}

pub fn gortex_all_projects_from_ownership(ownership: &super::types::GortexMCPOwnership) -> Vec<String> {
    let mut projects = Vec::new();
    for record in ownership.project_mcp.values() {
        let clean = clean_path_str(&record.project);
        if !clean.is_empty() {
            projects.push(clean);
        }
    }
    for record in ownership.project_prompts.values() {
        let clean = clean_path_str(&record.project);
        if !clean.is_empty() {
            projects.push(clean);
        }
    }
    projects.sort();
    projects.dedup();
    projects
}

pub fn gortex_project_dir(project: &str) -> PathBuf {
    Path::new(&clean_path_str(project)).join(".gortex")
}

fn cleanup_empty_rule_parent_dir(rule_path: &Path) {
    if let Some(parent) = rule_path.parent() {
        let name = parent.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name == "rules" {
            let _ = fs::remove_dir(parent);
            if let Some(grand) = parent.parent() {
                if grand.file_name().and_then(|s| s.to_str()) == Some(".cursor") {
                    let _ = fs::remove_dir(grand);
                }
            }
        } else if name == ".github" {
            let _ = fs::remove_dir(parent);
        }
    }
}

pub fn ensure_project_gortex_docs_mode(
    project: &str,
    install_root: &Path,
    overwrite_existing: bool,
) -> Vec<String> {
    ensure_project_gortex_docs_mode_with_filter(project, install_root, overwrite_existing, None)
}

pub fn ensure_project_gortex_docs_mode_with_filter(
    project: &str,
    install_root: &Path,
    overwrite_existing: bool,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    let proj_path = Path::new(&project_clean);
    if !proj_path.is_dir() {
        return vec![format!("项目提示词: 项目目录不存在，已跳过 {}", project_clean)];
    }

    let gortex_dir = gortex_project_dir(&project_clean);
    let language = current_prompt_language();
    let embedded_docs = super::integrations::gortex_embedded_prompt_docs_for_language(language);
    let is_doc_enabled = |name: &str| {
        enabled_docs
            .map(|set| {
                prompt_doc_key_from_name(name)
                    .map(|key| doc_enabled_by_key(set, key))
                    .unwrap_or_else(|| set.contains(name))
            })
            .unwrap_or(true)
    };

    let mut enabled_entries: Vec<(String, Vec<u8>)> = Vec::new();
    // Remove every localized filename before recreating the selected language. This
    // prevents a language switch from leaving stale Chinese/English files behind.
    let mut disabled_names: BTreeSet<String> =
        all_prompt_doc_filenames().map(str::to_string).collect();
    for (name, bytes) in embedded_docs {
        if is_doc_enabled(&name) {
            disabled_names.remove(&name);
            enabled_entries.push((name, bytes));
        }
    }

    if !overwrite_existing {
        let all_enabled_present = enabled_entries
            .iter()
            .all(|(name, _)| gortex_dir.join(name).is_file());
        let no_disabled_present = !gortex_dir.is_dir()
            || disabled_names
                .iter()
                .all(|name| !gortex_dir.join(name).is_file());
        if (enabled_entries.is_empty() || gortex_dir.is_dir())
            && all_enabled_present
            && no_disabled_present
        {
            return warnings;
        }
    }

    if enabled_entries.is_empty() && !gortex_dir.is_dir() {
        return warnings;
    }

    if !enabled_entries.is_empty() {
        if let Err(e) = fs::create_dir_all(&gortex_dir) {
            warnings.push(format!("创建 .gortex 目录失败 ({}): {}", gortex_dir.display(), e));
            return warnings;
        }
    }

    let mut ownership = match read_gortex_ownership(install_root) {
        Ok(o) => o,
        Err(e) => {
            warnings.push(e);
            return warnings;
        }
    };

    if overwrite_existing {
        let norm_proj = project_clean.replace('/', "\\").to_ascii_lowercase();
        ownership.project_prompts.retain(|_, v| {
            !(v.agent == "gortex-doc"
                && v.project.replace('/', "\\").to_ascii_lowercase() == norm_proj)
        });
    }

    if gortex_dir.is_dir() {
        for disabled_name in &disabled_names {
            let target = gortex_dir.join(disabled_name);
            if target.is_file() {
                if let Err(e) = fs::remove_file(&target) {
                    warnings.push(format!("删除已禁用项目提示词 {} 失败: {}", target.display(), e));
                    continue;
                }
            }
            gortex_delete_project_prompt_record_for_path(
                &mut ownership,
                &project_clean,
                &target.to_string_lossy(),
            );
        }
    }

    for (name, embedded_bytes) in &enabled_entries {
        let target = gortex_dir.join(name);
        if !overwrite_existing && target.is_file() {
            continue;
        }
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if target.exists() {
            if let Err(e) = fs::remove_file(&target) {
                warnings.push(format!("删除旧项目提示词 {} 失败: {}", target.display(), e));
                continue;
            }
        }
        let rendered_bytes =
            super::integrations::render_gortex_prompt_doc_bytes_for_language(
                language,
                name,
                embedded_bytes,
                enabled_docs,
            );
        if let Err(e) = fs::write(&target, &rendered_bytes) {
            warnings.push(format!("写入项目提示词 {} 失败: {}", target.display(), e));
            continue;
        }
        let embedded_fp = gortex_artifact_fingerprint(&rendered_bytes);
        gortex_project_prompt_record(
            &mut ownership,
            "gortex-doc",
            &project_clean,
            &target.to_string_lossy(),
            &embedded_fp,
        );
    }

    if enabled_entries.is_empty() && gortex_dir.is_dir() {
        let _ = fs::remove_dir(&gortex_dir);
    }

    if let Err(e) = write_gortex_ownership(install_root, &ownership) {
        warnings.push(e);
    }

    warnings
}

pub fn remove_project_prompt_docs_by_names(
    project: &str,
    install_root: &Path,
    doc_names: &[String],
) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    if project_clean.is_empty() || doc_names.is_empty() {
        return warnings;
    }

    let gortex_dir = gortex_project_dir(&project_clean);
    let mut ownership = read_gortex_ownership(install_root).unwrap_or_default();
    let before_count = ownership.project_prompts.len();

    if gortex_dir.is_dir() {
        for name in doc_names {
            let target = gortex_dir.join(name);
            if target.is_file() {
                if let Err(e) = fs::remove_file(&target) {
                    warnings.push(format!("删除项目提示词 {} 失败: {}", target.display(), e));
                    continue;
                }
            }
            gortex_delete_project_prompt_record_for_path(
                &mut ownership,
                &project_clean,
                &target.to_string_lossy(),
            );
        }
        let _ = fs::remove_dir(&gortex_dir);
    } else {
        for name in doc_names {
            let target = gortex_dir.join(name);
            gortex_delete_project_prompt_record_for_path(
                &mut ownership,
                &project_clean,
                &target.to_string_lossy(),
            );
        }
    }

    if ownership.project_prompts.len() != before_count {
        if let Err(e) = write_gortex_ownership(install_root, &ownership) {
            warnings.push(e);
        }
    }

    warnings
}

pub fn ensure_project_gortex_prompt_docs(project: &str, install_root: &Path) -> Vec<String> {
    ensure_project_gortex_prompt_docs_with_cursor(
        project,
        install_root,
        gortex_agent_available("cursor"),
    )
}

pub fn ensure_project_gortex_prompt_docs_with_cursor(
    project: &str,
    install_root: &Path,
    cursor_available: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    let proj_path = Path::new(&project_clean);
    if !proj_path.is_dir() {
        return vec![format!("项目提示词: 项目目录不存在，已跳过 {}", project_clean)];
    }

    let gortex_dir = gortex_project_dir(&project_clean);
    if let Err(e) = fs::create_dir_all(&gortex_dir) {
        warnings.push(format!("创建 .gortex 目录失败 ({}): {}", gortex_dir.display(), e));
        return warnings;
    }

    let mut ownership = match read_gortex_ownership(install_root) {
        Ok(o) => o,
        Err(e) => {
            warnings.push(e);
            return warnings;
        }
    };

    gortex_delete_project_prompt_records(&mut ownership, &project_clean);
    for name in all_prompt_doc_filenames() {
        let stale = gortex_dir.join(name);
        if stale.is_file() {
            let _ = fs::remove_file(stale);
        }
    }

    for (name, embedded_bytes) in gortex_embedded_prompt_docs() {
        let target = gortex_dir.join(&name);
        if let Some(parent) = target.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if target.exists() {
            if let Err(e) = fs::remove_file(&target) {
                warnings.push(format!("删除旧项目提示词 {} 失败: {}", target.display(), e));
                continue;
            }
        }
        if let Err(e) = fs::write(&target, &embedded_bytes) {
            warnings.push(format!("写入项目提示词 {} 失败: {}", target.display(), e));
            continue;
        }
        let embedded_fp = gortex_artifact_fingerprint(&embedded_bytes);
        gortex_project_prompt_record(
            &mut ownership,
            "gortex-doc",
            &project_clean,
            &target.to_string_lossy(),
            &embedded_fp,
        );
    }

    // 清理早期版本错误写到项目根目录的平台规则块，改为统一走平台全局内置提示词 + 项目级 .gortex/ 分层文档
    for (_, rule_path) in gortex_legacy_project_rule_files(&project_clean) {
        match remove_gortex_prompt(&rule_path, "") {
            Ok(_) => cleanup_empty_rule_parent_dir(&rule_path),
            Err(e) => warnings.push(format!("清理旧版项目规则 {} 失败: {}", rule_path.display(), e)),
        }
    }

    let cursor_rule = gortex_cursor_rule_path(&project_clean);
    if cursor_available {
        let builtin_body = gortex_builtin_prompt_body_for_docs(None);
        match upsert_gortex_cursor_prompt(&cursor_rule, &builtin_body) {
            Ok((_, fp)) => {
                gortex_project_prompt_record(
                    &mut ownership,
                    "cursor",
                    &project_clean,
                    &cursor_rule.to_string_lossy(),
                    &fp,
                );
            }
            Err(e) => warnings.push(format!("写入 Cursor 项目规则 {} 失败: {}", cursor_rule.display(), e)),
        }
    } else {
        match remove_gortex_prompt(&cursor_rule, "") {
            Ok(_) => cleanup_empty_rule_parent_dir(&cursor_rule),
            Err(e) => warnings.push(format!("清理 Cursor 项目规则 {} 失败: {}", cursor_rule.display(), e)),
        }
    }

    if let Err(e) = write_gortex_ownership(install_root, &ownership) {
        warnings.push(e);
    }

    warnings
}

pub fn upsert_project_cursor_rule_owned(project: &str, install_root: &Path) -> Vec<String> {
    upsert_project_cursor_rule_owned_with_docs(project, install_root, None)
}

/// 按当前 UI 开关与语言动态重建项目 Cursor 规则块（先移除旧受管块，再写入新版本，保留用户自定义内容）。
pub fn upsert_project_cursor_rule_owned_with_docs(
    project: &str,
    install_root: &Path,
    enabled_docs: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    if !Path::new(&project_clean).is_dir() {
        return warnings;
    }
    let cursor_rule = gortex_cursor_rule_path(&project_clean);
    if let Err(e) = remove_gortex_prompt(&cursor_rule, "") {
        warnings.push(format!("清理旧 Cursor 项目规则 {} 失败: {}", cursor_rule.display(), e));
    }
    let builtin_body = gortex_builtin_prompt_body_for_docs(enabled_docs);
    match upsert_gortex_cursor_prompt(&cursor_rule, &builtin_body) {
        Ok((_, fp)) => {
            if let Ok(mut ownership) = read_gortex_ownership(install_root) {
                gortex_project_prompt_record(
                    &mut ownership,
                    "cursor",
                    &project_clean,
                    &cursor_rule.to_string_lossy(),
                    &fp,
                );
                if let Err(e) = write_gortex_ownership(install_root, &ownership) {
                    warnings.push(e);
                }
            }
        }
        Err(e) => warnings.push(format!("写入 Cursor 项目规则 {} 失败: {}", cursor_rule.display(), e)),
    }
    warnings
}

pub fn remove_project_cursor_rule_owned(project: &str, install_root: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    if project_clean.is_empty() {
        return warnings;
    }
    let cursor_rule = gortex_cursor_rule_path(&project_clean);
    match remove_gortex_prompt(&cursor_rule, "") {
        Ok(_) => cleanup_empty_rule_parent_dir(&cursor_rule),
        Err(e) => warnings.push(format!("移除 Cursor 项目规则 {} 失败: {}", cursor_rule.display(), e)),
    }
    if let Ok(mut ownership) = read_gortex_ownership(install_root) {
        let norm_proj = project_clean.replace('/', "\\").to_ascii_lowercase();
        ownership.project_prompts.retain(|_, v| {
            !(v.agent == "cursor"
                && v.project.replace('/', "\\").to_ascii_lowercase() == norm_proj)
        });
        if let Err(e) = write_gortex_ownership(install_root, &ownership) {
            warnings.push(e);
        }
    }
    warnings
}

pub fn remove_project_gortex_prompt_docs(
    project: &str,
    install_root: &Path,
    purge_gortex_dir: bool,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let project_clean = clean_path_str(project);
    if project_clean.is_empty() {
        return warnings;
    }

    for (_, rule_path) in gortex_all_project_rule_files(&project_clean) {
        match remove_gortex_prompt(&rule_path, "") {
            Ok(_) => cleanup_empty_rule_parent_dir(&rule_path),
            Err(e) => warnings.push(format!("移除项目规则 {} 失败: {}", rule_path.display(), e)),
        }
    }

    let gortex_dir = gortex_project_dir(&project_clean);
    let mut ownership = read_gortex_ownership(install_root).unwrap_or_default();

    if gortex_dir.is_dir() {
        if purge_gortex_dir {
            if let Err(e) = fs::remove_dir_all(&gortex_dir) {
                warnings.push(format!("删除项目 .gortex 目录失败 ({}): {}", gortex_dir.display(), e));
            }
        } else {
            // 删除中文与英文两套受管文件，避免语言切换或升级后残留另一版本。
            let managed_names: std::collections::BTreeSet<String> =
                all_prompt_doc_filenames().map(str::to_string).collect();

            for fname in managed_names {
                let fpath = gortex_dir.join(&fname);
                if fpath.is_file() {
                    if let Err(e) = fs::remove_file(&fpath) {
                        warnings.push(format!("删除项目提示词 {} 失败: {}", fpath.display(), e));
                    }
                }
            }
            let _ = fs::remove_dir(&gortex_dir);
        }
    }

    gortex_delete_project_prompt_records(&mut ownership, &project_clean);
    if let Err(e) = write_gortex_ownership(install_root, &ownership) {
        warnings.push(e);
    }

    warnings
}

pub fn gortex_project_exclude_entries() -> &'static [&'static str] {
    &[
        ".gortex/",
        "/.gortex.yaml",
        "/.mcp.json",
        "/.cursor/mcp.json",
        "/.cursor/rules/gortex-workflow.mdc",
        "/.github/mcp.json",
        "/.codex/config.toml",
        "/.gemini/settings.json",
        "/opencode.json",
    ]
}

pub fn resolve_git_info_exclude_path(project: &str) -> Option<PathBuf> {
    let project_clean = clean_path_str(project);
    let proj_path = Path::new(&project_clean);
    let dot_git = proj_path.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git).ok()?;
        let raw = content
            .lines()
            .find_map(|line| line.trim().strip_prefix("gitdir:"))?
            .trim();
        let candidate = PathBuf::from(raw);
        let resolved = if candidate.is_absolute() {
            candidate
        } else {
            proj_path.join(candidate)
        };
        let commondir_file = resolved.join("commondir");
        if commondir_file.is_file() {
            if let Ok(common_raw) = fs::read_to_string(&commondir_file) {
                let common_trim = common_raw.trim();
                if !common_trim.is_empty() {
                    let common_path = PathBuf::from(common_trim);
                    if common_path.is_absolute() {
                        common_path
                    } else {
                        resolved.join(common_path)
                    }
                } else {
                    resolved
                }
            } else {
                resolved
            }
        } else {
            resolved
        }
    } else {
        return None;
    };

    Some(git_dir.join("info").join("exclude"))
}

pub fn sync_project_git_exclude(project: &str, remove: bool) -> Result<bool, String> {
    let Some(exclude_path) = resolve_git_info_exclude_path(project) else {
        return Ok(false);
    };

    let existing = if exclude_path.is_file() {
        fs::read_to_string(&exclude_path)
            .map_err(|e| format!("读取 .git/info/exclude 失败: {}", e))?
    } else {
        if remove {
            return Ok(false);
        }
        String::new()
    };

    let had_crlf = existing.contains("\r\n");
    let norm = normalize_gortex_line_endings(&existing);
    let has_block = match (
        norm.find(GORTEX_GIT_EXCLUDE_START),
        norm.rfind(GORTEX_GIT_EXCLUDE_END),
    ) {
        (Some(s), Some(e)) => e >= s,
        _ => false,
    };

    if remove && !has_block {
        return Ok(false);
    }

    let mut stripped = if let (Some(s), Some(e)) = (
        norm.find(GORTEX_GIT_EXCLUDE_START),
        norm.rfind(GORTEX_GIT_EXCLUDE_END),
    ) {
        if e >= s {
            let mut end = e + GORTEX_GIT_EXCLUDE_END.len();
            if end < norm.len() && norm.as_bytes()[end] == b'\n' {
                end += 1;
            }
            format!("{}{}", &norm[..s], &norm[end..])
        } else {
            norm.clone()
        }
    } else {
        norm.clone()
    };

    stripped = stripped.trim_end_matches('\n').to_string();
    let next = if remove {
        if stripped.is_empty() {
            String::new()
        } else {
            format!("{}\n", stripped)
        }
    } else {
        let mut block = String::from(GORTEX_GIT_EXCLUDE_START);
        block.push('\n');
        for item in gortex_project_exclude_entries() {
            block.push_str(item);
            block.push('\n');
        }
        block.push_str(GORTEX_GIT_EXCLUDE_END);
        block.push('\n');
        if stripped.is_empty() {
            block
        } else {
            format!("{}\n\n{}", stripped, block)
        }
    };

    if next == norm {
        return Ok(false);
    }

    let final_content = if had_crlf {
        next.replace('\n', "\r\n")
    } else {
        next
    };

    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建 .git/info 目录失败: {}", e))?;
    }
    fs::write(&exclude_path, final_content)
        .map_err(|e| format!("写入 .git/info/exclude 失败: {}", e))?;
    Ok(true)
}

#[derive(Debug, Clone, Default)]
pub struct ProjectGortexStatus {
    pub project_dir_exists: bool,
    pub gortex_dir_exists: bool,
    pub prompt_configured: bool,
    pub prompt_complete: bool,
    pub prompt_file_count: usize,
    pub project_mcp_configured: bool,
    pub project_mcp_complete: bool,
    pub project_mcp_agents: Vec<String>,
    pub rule_status_by_agent: BTreeMap<String, (bool, bool)>,
}

pub fn mcp_entry_matches_expected_runtime(
    entry: &Value,
    is_opencode: bool,
    expected_install_root: Option<&Path>,
    expected_exe: Option<&str>,
) -> bool {
    let basic_ok = if is_opencode {
        gortex_opencode_entry_looks_managed(entry)
    } else {
        gortex_mcp_entry_looks_managed(entry)
    };
    if !basic_ok {
        return false;
    }

    if let Some(root) = expected_install_root {
        let expected_sock = clean_path_str(&root.join("run").join("daemon.sock").to_string_lossy());
        let env_obj = if is_opencode {
            entry.get("environment").and_then(|v| v.as_object())
        } else {
            entry.get("env").and_then(|v| v.as_object())
        };
        let actual_sock = env_obj
            .and_then(|m| m.get("GORTEX_DAEMON_SOCKET"))
            .and_then(|v| v.as_str())
            .map(clean_path_str)
            .unwrap_or_default();
        if actual_sock.is_empty() || !actual_sock.eq_ignore_ascii_case(&expected_sock) {
            return false;
        }
    }

    if let Some(exe) = expected_exe {
        let clean_expected = clean_path_str(exe);
        let cmd_args: Vec<&str> = if is_opencode {
            entry
                .get("command")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default()
        } else {
            entry
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default()
        };
        if let Some(pos) = cmd_args.iter().position(|&a| a == "--gortex") {
            let actual_gortex = cmd_args
                .get(pos + 1)
                .map(|s| clean_path_str(s))
                .unwrap_or_default();
            if actual_gortex.is_empty() || !actual_gortex.eq_ignore_ascii_case(&clean_expected) {
                return false;
            }
        }
    }

    true
}

/// 轻量级存在性检查：判断项目级 MCP 配置文件中是否存在 gortex 项（不校验内容与指纹）。
pub fn project_mcp_entry_exists(agent: &str, cfg_path: &Path) -> bool {
    if !cfg_path.is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(cfg_path) else {
        return false;
    };
    match agent {
        "codex" => extract_codex_gortex_section(&content).0.is_some(),
        "opencode" => parse_jsonc_value(&content)
            .ok()
            .and_then(|v| v.get("mcp")?.get("gortex").cloned())
            .is_some(),
        "vscode" => parse_jsonc_value(&content)
            .ok()
            .and_then(|v| v.get("servers")?.get("gortex").cloned())
            .is_some(),
        _ => parse_jsonc_value(&content)
            .ok()
            .and_then(|v| v.get("mcpServers")?.get("gortex").cloned())
            .is_some(),
    }
}

/// 轻量级存在性检查：判断项目 Cursor 规则文件是否包含 Gortex 标记。
pub fn project_cursor_rule_markers_exist(rule_path: &Path) -> bool {
    if !rule_path.is_file() {
        return false;
    }
    let Ok(data) = fs::read(rule_path) else {
        return false;
    };
    let text = String::from_utf8_lossy(&data);
    match (
        text.find(super::integrations::GORTEX_RULES_START_MARKER),
        text.rfind(super::integrations::GORTEX_RULES_END_MARKER),
    ) {
        (Some(s), Some(e)) => e >= s,
        _ => false,
    }
}

/// 轻量级存在性检查：判断项目 .git/info/exclude 是否包含 Gortex 受管标记块。
pub fn project_git_exclude_markers_exist(exclude_path: &Path) -> bool {
    if !exclude_path.is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(exclude_path) else {
        return false;
    };
    match (
        content.find(GORTEX_GIT_EXCLUDE_START),
        content.rfind(GORTEX_GIT_EXCLUDE_END),
    ) {
        (Some(s), Some(e)) => e >= s,
        _ => false,
    }
}

pub fn inspect_project_gortex_status(project: &str) -> ProjectGortexStatus {
    inspect_project_gortex_status_for_root(project, None, None)
}

pub fn inspect_project_gortex_status_for_root(
    project: &str,
    expected_install_root: Option<&Path>,
    expected_exe: Option<&str>,
) -> ProjectGortexStatus {
    inspect_project_gortex_status_with_prompt_docs(project, expected_install_root, expected_exe, None)
}

pub fn inspect_project_gortex_status_with_prompt_docs(
    project: &str,
    expected_install_root: Option<&Path>,
    expected_exe: Option<&str>,
    enabled_docs: Option<&BTreeSet<String>>,
) -> ProjectGortexStatus {
    let clean = clean_path_str(project);
    let p = Path::new(&clean);
    let mut status = ProjectGortexStatus::default();
    if clean.is_empty() || !p.is_dir() {
        return status;
    }
    status.project_dir_exists = true;

    let gortex_dir = gortex_project_dir(&clean);
    status.gortex_dir_exists = gortex_dir.is_dir();

    if status.gortex_dir_exists {
        if let Ok(entries) = fs::read_dir(&gortex_dir) {
            for entry in entries.flatten() {
                let fp = entry.path();
                if fp.is_file()
                    && fp
                        .extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.eq_ignore_ascii_case("md"))
                        .unwrap_or(false)
                {
                    status.prompt_file_count += 1;
                }
            }
        }
    }

    let prompt_language = current_prompt_language();
    let enabled_target_docs: Vec<&str> = PROMPT_DOC_KEYS
        .iter()
        .filter(|&&key| {
            enabled_docs
                .map(|set| doc_enabled_by_key(set, key))
                .unwrap_or(true)
        })
        .filter_map(|&key| prompt_doc_filename(prompt_language, key))
        .collect();
    let disabled_target_docs: Vec<&str> = PROMPT_DOC_KEYS
        .iter()
        .filter(|&&key| {
            !enabled_docs
                .map(|set| doc_enabled_by_key(set, key))
                .unwrap_or(true)
        })
        .filter_map(|&key| prompt_doc_filename(prompt_language, key))
        .collect();

    let (prompt_configured, prompt_complete) = if enabled_target_docs.is_empty() {
        (false, false)
    } else {
        let required_doc_name =
            prompt_doc_filename(prompt_language, "required").unwrap_or(GORTEX_REQUIRED_PROMPT_FILE);
        let required_doc_exists = if enabled_target_docs.contains(&required_doc_name) {
            gortex_dir.join(required_doc_name).is_file()
        } else {
            enabled_target_docs
                .iter()
                .any(|name| gortex_dir.join(name).is_file())
        };
        let enabled_docs_complete = enabled_target_docs
            .iter()
            .all(|name| gortex_dir.join(name).is_file());
        let no_disabled_leftover = !status.gortex_dir_exists
            || disabled_target_docs
                .iter()
                .all(|name| !gortex_dir.join(name).is_file());
        (
            required_doc_exists,
            status.gortex_dir_exists && enabled_docs_complete && no_disabled_leftover,
        )
    };

    let expected_rule_block = normalize_gortex_line_endings(&gortex_prompt_block(
        &super::integrations::gortex_builtin_prompt_body_for_language(
            prompt_language,
            enabled_docs,
        ),
    ))
    .trim()
    .to_string();

    let mut cursor_present = false;
    let mut cursor_complete = false;
    let cursor_rule = gortex_cursor_rule_path(&clean);
    if cursor_rule.is_file() {
        if let Ok(data) = fs::read(&cursor_rule) {
            if let Some(block) = gortex_marked_block(&data) {
                cursor_present = true;
                let (_, front_present, front_valid) =
                    gortex_cursor_frontmatter_info(&String::from_utf8_lossy(&data));
                cursor_complete = front_present
                    && front_valid
                    && prompt_block_matches_head_tail(&block, &expected_rule_block)
                    && super::integrations::prompt_block_matches_language(&block, prompt_language);
            }
        }
    }
    status
        .rule_status_by_agent
        .insert("cursor".to_string(), (cursor_present, cursor_complete));

    status.prompt_configured = prompt_configured;
    status.prompt_complete = prompt_complete;

    let mut all_mcp_complete = true;
    for agent in GORTEX_PROJECT_MCP_AGENTS {
        let Some(cfg_path) = gortex_project_mcp_config_path(agent, &clean) else {
            continue;
        };
        let agent_avail = gortex_agent_available(agent);
        let (configured, complete) = if cfg_path.is_file() {
            if let Ok(content) = fs::read_to_string(&cfg_path) {
                match *agent {
                    "codex" => {
                        let (block, _) = extract_codex_gortex_section(&content);
                        let parsed = block.as_deref().and_then(parse_codex_gortex_section_to_json);
                        let c = block.is_some();
                        let ok = parsed
                            .as_ref()
                            .map(|e| mcp_entry_matches_expected_runtime(e, false, expected_install_root, expected_exe))
                            .unwrap_or(false);
                        (c, ok)
                    }
                    "opencode" => {
                        let parsed = parse_jsonc_value(&content).ok();
                        let entry = parsed
                            .as_ref()
                            .and_then(|v| v.get("mcp"))
                            .and_then(|m| m.get("gortex"));
                        let c = entry.is_some();
                        let ok = entry
                            .map(|e| mcp_entry_matches_expected_runtime(e, true, expected_install_root, expected_exe))
                            .unwrap_or(false);
                        (c, ok)
                    }
                    "vscode" => {
                        let parsed = parse_jsonc_value(&content).ok();
                        let entry = parsed
                            .as_ref()
                            .and_then(|v| v.get("servers"))
                            .and_then(|m| m.get("gortex"));
                        let c = entry.is_some();
                        let ok = entry
                            .map(|e| mcp_entry_matches_expected_runtime(e, false, expected_install_root, expected_exe))
                            .unwrap_or(false);
                        (c, ok)
                    }
                    _ => {
                        let parsed = parse_jsonc_value(&content).ok();
                        let entry = parsed
                            .as_ref()
                            .and_then(|v| v.get("mcpServers"))
                            .and_then(|m| m.get("gortex"));
                        let c = entry.is_some();
                        let ok = entry
                            .map(|e| mcp_entry_matches_expected_runtime(e, false, expected_install_root, expected_exe))
                            .unwrap_or(false);
                        (c, ok)
                    }
                }
            } else {
                (false, false)
            }
        } else {
            (false, false)
        };

        if configured {
            status.project_mcp_agents.push((*agent).to_string());
            status.project_mcp_configured = true;
            if !complete {
                all_mcp_complete = false;
            }
        } else if agent_avail {
            all_mcp_complete = false;
        }
    }
    status.project_mcp_complete = status.project_mcp_configured && all_mcp_complete;

    status
}
