#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use crate::tools::gortex::ownership::*;
    use crate::tools::gortex::reconcile::*;
    use crate::tools::gortex::service::{
        GortexService, UntrackCliOutcome, build_gortex_project_infos,
        classify_gortex_daemon_repo_status, classify_gortex_untrack_cli_output,
        has_gortex_database_files,
    };
    use crate::tools::gortex::types::*;
    use crate::tools::gortex::windows::*;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    fn test_prompt_doc_name(key: &str) -> &'static str {
        crate::tools::gortex::prompt_language::prompt_doc_filename(
            crate::tools::gortex::prompt_language::current_prompt_language(),
            key,
        )
        .expect("prompt document filename mapping")
    }

    fn test_prompt_is_chinese() -> bool {
        matches!(
            crate::tools::gortex::prompt_language::current_prompt_language(),
            crate::tools::gortex::prompt_language::PromptLanguage::Chinese
        )
    }

    #[test]
    fn test_ownership_ledger_roundtrip() {
        let mut ownership = GortexMCPOwnership {
            project_mcp_enabled: true,
            ..Default::default()
        };
        ownership.platforms.insert(
            "codex".to_string(),
            GortexOwnedMCP {
                fingerprint: "abc123hash".to_string(),
            },
        );
        ownership.artifacts.insert(
            "codex:prompt:default".to_string(),
            GortexOwnedArtifact {
                agent: "codex".to_string(),
                kind: "prompt".to_string(),
                path: "C:\\Users\\tester\\.codex\\AGENTS.md".to_string(),
                event: None,
                fingerprint: "hash456".to_string(),
                command: None,
                group_fingerprint: None,
                handler_fingerprint: None,
            },
        );

        let json_str = serde_json::to_string(&ownership).expect("serialize");
        let parsed: GortexMCPOwnership = serde_json::from_str(&json_str).expect("deserialize");
        assert!(parsed.project_mcp_enabled);
        assert_eq!(parsed.platforms.len(), 1);
        assert_eq!(parsed.artifacts.len(), 1);
    }

    #[test]
    fn test_clean_gortex_project_slug() {
        assert_eq!(clean_gortex_project_slug("C:\\projects\\demo-project"), "demo-project");
        assert_eq!(clean_gortex_project_slug("C:/projects/my-project@v1"), "my-project");
        assert_eq!(clean_gortex_project_slug(""), "project");
    }

    #[test]
    fn test_path_normalization() {
        let entry = "C:\\tools\\gortex\\bin";
        let path_val = "C:\\Windows\\System32;C:\\tools\\gortex\\bin;D:\\Tools";
        assert!(path_contains_entry(path_val, entry));
        assert!(path_contains_entry(path_val, "c:/tools/gortex/bin/"));

        let updated = update_path_entries(path_val, entry, false);
        assert!(!path_contains_entry(&updated, entry));
    }

    #[test]
    fn test_canonical_json_value_sorting() {
        let v1 = json!({ "b": 2, "a": 1, "nested": { "z": 9, "x": 8 } });
        let canon1 = canonical_json_value(&v1);
        let fp1 = gortex_json_artifact_fingerprint(&v1);

        let v2 = json!({ "nested": { "x": 8, "z": 9 }, "a": 1, "b": 2 });
        let canon2 = canonical_json_value(&v2);
        let fp2 = gortex_json_artifact_fingerprint(&v2);

        assert_eq!(canon1, canon2);
        assert_eq!(fp1, fp2);
    }

    #[test]
    fn test_codex_toml_gortex_stripping() {
        let sample = r#"
model = "gpt-5.6-luna"

[plugins."browser@openai-bundled"]
enabled = true

[mcp_servers.gortex]
command = "C:\\path\\to\\gortex.exe"
args = ["mcp"]
startup_timeout_sec = 90
[mcp_servers.gortex.env]
XDG_CONFIG_HOME = "C:\\path\\config"
XDG_DATA_HOME = "C:\\path\\data"

[windows]
sandbox = "elevated"
"#;

        let mut lines = Vec::new();
        let mut skipping = false;
        for line in sample.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("[mcp_servers.gortex]") || trimmed.starts_with("[mcp_servers.gortex.") {
                skipping = true;
                continue;
            }
            if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[mcp_servers.gortex") {
                skipping = false;
            }
            if !skipping {
                lines.push(line);
            }
        }
        let stripped = lines.join("\n");
        assert!(!stripped.contains("[mcp_servers.gortex]"));
        assert!(!stripped.contains("[mcp_servers.gortex.env]"));
        assert!(!stripped.contains("XDG_CONFIG_HOME"));
        assert!(stripped.contains("gpt-5.6-luna"));
        assert!(stripped.contains("sandbox = \"elevated\""));
    }

    #[test]
    fn test_global_codex_config_valid() {
        let path = std::path::Path::new(r"C:\Users\Administrator\.codex\config.toml");
        if path.is_file() {
            let content = std::fs::read_to_string(path).expect("read codex config.toml");
            let parsed: Result<toml::Value, _> = toml::from_str(&content);
            assert!(parsed.is_ok(), "Failed to parse config.toml: {:?}", parsed.err());
        }
    }

    #[test]
    fn test_codex_mcp_registration_lifecycle() {
        let mut content = "model = \"gpt-5.6-luna\"\n\n[desktop]\nsandbox = \"elevated\"\n".to_string();
        let toml_block = "\r\n[mcp_servers.gortex]\r\ncommand = \"C:\\\\path\\\\gortex.exe\"\r\nargs = [\"mcp\"]\r\nstartup_timeout_sec = 90\r\n[mcp_servers.gortex.env]\r\nXDG_CONFIG_HOME = \"C:\\\\path\\\\config\"\r\n";

        // 1. Initial register
        let mut lines = Vec::new();
        let mut skipping = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("[mcp_servers.gortex]") || trimmed.starts_with("[mcp_servers.gortex.") {
                skipping = true;
                continue;
            }
            if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[mcp_servers.gortex") {
                skipping = false;
            }
            if !skipping {
                lines.push(line);
            }
        }
        let mut res = lines.join("\r\n");
        res.push_str(toml_block);
        content = res;

        let parsed1: Result<toml::Value, _> = toml::from_str(&content);
        assert!(parsed1.is_ok(), "Failed after 1st register: {:?}", parsed1.err());

        // 2. Second register (update/overwrite)
        let mut lines = Vec::new();
        let mut skipping = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("[mcp_servers.gortex]") || trimmed.starts_with("[mcp_servers.gortex.") {
                skipping = true;
                continue;
            }
            if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[mcp_servers.gortex") {
                skipping = false;
            }
            if !skipping {
                lines.push(line);
            }
        }
        let mut res = lines.join("\r\n");
        res.push_str(toml_block);
        content = res;

        let parsed2: Result<toml::Value, _> = toml::from_str(&content);
        assert!(parsed2.is_ok(), "Failed after 2nd register: {:?}", parsed2.err());
        assert_eq!(content.matches("[mcp_servers.gortex.env]").count(), 1);

        // 3. Unregister
        let mut lines = Vec::new();
        let mut skipping = false;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("[mcp_servers.gortex]") || trimmed.starts_with("[mcp_servers.gortex.") {
                skipping = true;
                continue;
            }
            if skipping && trimmed.starts_with('[') && !trimmed.starts_with("[mcp_servers.gortex") {
                skipping = false;
            }
            if !skipping {
                lines.push(line);
            }
        }
        content = lines.join("\r\n");

        let parsed3: Result<toml::Value, _> = toml::from_str(&content);
        assert!(parsed3.is_ok(), "Failed after unregister: {:?}", parsed3.err());
        assert!(!content.contains("[mcp_servers.gortex]"));
        assert!(!content.contains("[mcp_servers.gortex.env]"));
    }

    #[test]
    fn test_gortex_runtime_state_deserialization() {
        let sample = r#"{
            "pid": 11360,
            "backend_path": "C:\\test\\store.sqlite",
            "startup_phase": "migrating",
            "startup_started_at": 1793187091083,
            "startup_updated_at": 1793187578145
        }"#;
        let st: GortexRuntimeState = serde_json::from_str(sample).expect("parse runtime state");
        assert_eq!(st.pid, Some(11360));
        assert_eq!(st.startup_phase.as_deref(), Some("migrating"));
        assert_eq!(st.startup_started_at, Some(1793187091083));
    }

    #[test]
    fn test_gortex_embedded_prompt_assets_and_builtin_body() {
        use crate::tools::gortex::integrations::{
            gortex_builtin_prompt_body, gortex_embedded_prompt_docs,
        };
        use crate::tools::gortex::prompt_language::{
            current_prompt_language, prompt_doc_filenames,
        };

        let docs = gortex_embedded_prompt_docs();
        let expected_files: Vec<&str> = prompt_doc_filenames(current_prompt_language()).collect();
        for required in expected_files {
            assert!(
                docs.iter().any(|(name, _)| name == required),
                "missing embedded prompt doc: {}",
                required
            );
        }

        let body = gortex_builtin_prompt_body();
        assert!(body.contains(".gortex/使用gortex-mcp前必读内容.md"));
        assert!(body.contains("前置必读与未纳管兜底"));
        assert!(body.contains("unbound_global"));
        assert!(body.contains("options.repo"));
        assert!(body.contains("set_active_project"));
        assert!(body.contains("无需重复读取"));
        assert!(body.contains("不禁用宿主原生工具"));
        assert!(body.contains("UTF-8"));
        assert!(body.contains("全程（含所有工具调用、文件读写与终端命令）必须使用 UTF-8 编码，使用其他编码或格式须事先经用户明确确认"));
        assert!(body.contains("严禁在终端运行任何 `gortex` CLI 命令"));
        assert!(body.contains("严禁跳过分文档"));
        assert!(body.contains("目录已经具备各个检索、精读、分析、改码的完整命令需求"));
        assert!(body.contains("严禁与宿主原生读写/搜索/编辑工具混用"));
        assert!(body.contains("直接读取 Gortex 输出截断/落盘文件"));
        assert!(body.contains("编译/测试/运行调试"));
        assert!(!body.contains(".gortex/search.md"));
        assert!(!body.contains("code-Manager-rust"));
        assert!(!body.contains("gortex提示词.md"));

        let required_doc_name = test_prompt_doc_name("required");
        let required_doc = docs
            .iter()
            .find(|(name, _)| name == required_doc_name)
            .map(|(_, bytes)| String::from_utf8_lossy(bytes).to_string())
            .unwrap();
        assert!(required_doc.contains(".gortex/search.md"));
        assert!(required_doc.contains(".gortex/read.md"));
        assert!(required_doc.contains(".gortex/edit.md"));
        assert!(required_doc.contains(".gortex/refactor.md"));
        assert!(required_doc.contains(".gortex/change.md"));
        assert!(required_doc.contains(".gortex/analyze.md"));
        assert!(required_doc.contains(".gortex/relations.md"));
        assert!(required_doc.contains(".gortex/trace.md"));
        assert!(required_doc.contains(&format!(".gortex/{}", test_prompt_doc_name("other"))));
        if test_prompt_is_chinese() {
            assert!(required_doc.contains("落盘文件"));
            assert!(required_doc.contains("明确准许"));
        } else {
            assert!(required_doc.contains("spill file"));
            assert!(required_doc.contains("explicit permission"));
        }
        assert!(required_doc.contains("UTF-8"));
        assert!(required_doc.contains("unbound_global"));
        assert!(required_doc.contains("options.repo"));
    }

    #[test]
    fn test_gortex_daemon_status_json_deserialization() {
        let sample = r#"{
            "version": "v0.64.11+c7abb9b",
            "pid": 9796,
            "uptime_seconds": 16,
            "ready": true,
            "tracked_repos": [
                {
                    "prefix": "edit-rust",
                    "path": "C:\\EXEXX\\edit-rust",
                    "files": 92,
                    "nodes": 3186,
                    "edges": 19331,
                    "loading": false,
                    "missing": false
                },
                {
                    "prefix": "gortex",
                    "path": "E:\\aex\\Downloads\\gortex-0.64.11\\gortex-0.64.11",
                    "files": 2736,
                    "nodes": 247533,
                    "edges": 1482282,
                    "loading": true,
                    "missing": false
                }
            ]
        }"#;

        let st: GortexDaemonStatusJsonResponse = serde_json::from_str(sample).expect("parse daemon status json");
        assert_eq!(st.pid, Some(9796));
        assert_eq!(st.ready, Some(true));
        assert_eq!(st.tracked_repos.len(), 2);
        assert_eq!(st.tracked_repos[0].path, "C:\\EXEXX\\edit-rust");
        assert_eq!(st.tracked_repos[0].files, 92);
        assert_eq!(st.tracked_repos[0].nodes, 3186);
        assert!(!st.tracked_repos[0].loading);
        assert!(st.tracked_repos[1].loading);
    }

    #[test]
    fn test_gortex_status_response_takeover_serialization() {
        let resp = GortexStatusResponse {
            path: "C:\\Gortex\\bin\\gortex.exe".to_string(),
            managed_root: "C:\\Gortex".to_string(),
            managed_root_exists: true,
            version: "v0.64.11".to_string(),
            installed: true,
            managed_installed: true,
            installing: false,
            running: true,
            starting: false,
            startup_phase: None,
            any_process_running: true,
            unmanaged_process_running: false,
            process_id: Some(24152),
            activation_state: "running".to_string(),
            codex_available: true,
            codex_configured: true,
            codex_complete: true,
            claude_available: false,
            claude_configured: false,
            claude_complete: false,
            cursor_available: false,
            cursor_configured: false,
            cursor_complete: false,
            copilot_available: false,
            copilot_configured: false,
            copilot_complete: false,
            opencode_available: false,
            opencode_configured: false,
            opencode_complete: false,
            antigravity_available: true,
            antigravity_configured: true,
            antigravity_complete: true,
            gemini_available: false,
            gemini_configured: false,
            gemini_complete: false,
            codex_prompt: true,
            codex_prompt_complete: true,
            claude_prompt: false,
            claude_prompt_complete: false,
            cursor_prompt: false,
            cursor_prompt_complete: false,
            copilot_prompt: false,
            copilot_prompt_complete: false,
            opencode_prompt: false,
            opencode_prompt_complete: false,
            antigravity_prompt: true,
            antigravity_prompt_complete: true,
            gemini_prompt: false,
            gemini_prompt_complete: false,
            codex_hook: false,
            codex_hook_complete: false,
            claude_hook: false,
            claude_hook_complete: false,
            copilot_hook: false,
            copilot_hook_complete: false,
            opencode_hook: false,
            opencode_hook_complete: false,
            antigravity_hook: false,
            antigravity_hook_complete: false,
            gemini_hook: false,
            gemini_hook_complete: false,
            user_path: true,
            system_path: true,
            codex_trust_status: None,
            codex_trust_required: false,
            codex_trust_notice: None,
            codex_trust_steps: None,
            tracked_projects: vec!["C:\\EXEXX\\edit-rust".to_string()],
            tracked_details: None,
            daemon_health: Some("serving".to_string()),
            project_mcp_enabled: true,
            mcp_enabled: true,
            patrol_active: true,
            enabled_platform_count: 2,
            enabled_project_count: 1,
            has_mcp_artifacts: true,
            project_mcp_projects: None,
            project_prompt_ready_count: 1,
            project_prompt_total_count: 1,
            gortex_dir_ready_count: 1,
            legacy_global_prompt_present: false,
            default_project: "C:\\EXEXX\\edit-rust".to_string(),
            integration_present: true,
            active_task: None,
            pending_tasks: Vec::new(),
            task_notice: None,
            message: "Gortex daemon 正在运行，已自动受管接管 (PID: Some(24152))。".to_string(),
            takeover_state: Some("managed_adopted".to_string()),
            mcp_client_count: 1,
            gortex_process_count: 2,
            ..Default::default()
        };
        let s = serde_json::to_string(&resp).expect("serialize");
        assert!(s.contains("\"takeover_state\":\"managed_adopted\""));
        assert!(s.contains("\"mcp_client_count\":1"));
        assert!(s.contains("\"gortex_process_count\":2"));
    }

    #[test]
    fn test_reconcile_preserves_external_repos_and_config_helpers() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "edit_rust_reconcile_test_{}_{}",
            std::process::id(),
            nonce
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        let config_path = dir.join("config.yaml");

        // When seed_missing_ui_projects == false and config.yaml doesn't exist, it is not created.
        let ui_only = vec!["C:\\work\\app-a".to_string()];
        let created = ensure_gortex_global_config_workspaces_at_path(
            &config_path,
            "default",
            &ui_only,
            false,
        )
        .expect("reconcile absent config");
        assert!(!created);
        assert!(!config_path.exists());

        // Seed existing config with external repo, managed duplicate, and projects.* entry.
        let initial_yaml = r#"repos:
  - path: C:\work\external-repo
    name: ext-custom
    workspace: custom-ws
    project: ext-proj
  - path: C:\work\app-a
    workspace: other-ws
    project: wrong-slug
  - path: c:/work/app-a/
    workspace: dup-ws
projects:
  myproj:
    repos:
      - path: C:\work\in-project-repo
"#;
        std::fs::write(&config_path, initial_yaml).expect("write initial config");

        let changed = ensure_gortex_global_config_workspaces_at_path(
            &config_path,
            "default",
            &[
                "C:\\work\\app-a".to_string(),
                "C:\\work\\unseeded".to_string(),
            ],
            false,
        )
        .expect("reconcile existing config");
        assert!(changed);

        let paths = read_gortex_config_repo_paths(&config_path);
        assert!(paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\external-repo")));
        assert!(paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\in-project-repo")));
        assert_eq!(
            paths
                .iter()
                .filter(|p| p.eq_ignore_ascii_case("C:\\work\\app-a"))
                .count(),
            1
        );
        assert!(!paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\unseeded")));

        let raw_after = std::fs::read_to_string(&config_path).expect("read reconciled config");
        assert!(raw_after.contains("ext-custom"));
        assert!(raw_after.contains("custom-ws"));

        // seed_missing_ui_projects == true adds missing managed repos without dropping external ones.
        let seeded = ensure_gortex_global_config_workspaces_at_path(
            &config_path,
            "default",
            &[
                "C:\\work\\app-a".to_string(),
                "C:\\work\\seeded".to_string(),
            ],
            true,
        )
        .expect("seed missing config");
        assert!(seeded);
        assert!(read_gortex_config_repo_paths(&config_path)
            .iter()
            .any(|p| p.eq_ignore_ascii_case("C:\\work\\seeded")));

        // Upsert helper is idempotent and remove only removes top-level repos.
        assert!(
            upsert_project_in_gortex_config(&config_path, "default", "C:\\work\\upserted")
                .expect("first upsert")
        );
        assert!(
            !upsert_project_in_gortex_config(&config_path, "default", "C:\\work\\upserted")
                .expect("second upsert")
        );
        assert!(
            remove_project_from_gortex_config(&config_path, "c:/work/app-a")
                .expect("remove top-level")
        );
        assert!(
            !remove_project_from_gortex_config(&config_path, "C:\\work\\in-project-repo")
                .expect("remove projects.* should not alter projects section")
        );

        let final_paths = read_gortex_config_repo_paths(&config_path);
        assert!(!final_paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\app-a")));
        assert!(final_paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\external-repo")));
        assert!(final_paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\in-project-repo")));
        assert!(final_paths.iter().any(|p| p.eq_ignore_ascii_case("C:\\work\\upserted")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_classify_gortex_untrack_cli_output() {
        assert_eq!(
            classify_gortex_untrack_cli_output(true, r#"{"status":"forgotten"}"#, ""),
            UntrackCliOutcome::Forgotten
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(true, r#"{"status":"untracked"}"#, ""),
            UntrackCliOutcome::Untracked
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(true, r#"{"status":"evicted"}"#, ""),
            UntrackCliOutcome::Untracked
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(false, r#"{"condition":"repo_not_tracked"}"#, ""),
            UntrackCliOutcome::NotTracked
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(true, r#"{"demoted":true,"status":"demoted"}"#, ""),
            UntrackCliOutcome::Demoted
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(true, r#"{"status":"preview","plan":"ready"}"#, ""),
            UntrackCliOutcome::PreviewRequired
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(
                true,
                r#"{"status":"preview","plan":"blocked","blockers":["still wanted by project foo"]}"#,
                ""
            ),
            UntrackCliOutcome::Blocked("still wanted by project foo".to_string())
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(
                true,
                "",
                "[gortex] demoted D:\\repo to automatic lane"
            ),
            UntrackCliOutcome::Demoted
        );
        assert_eq!(
            classify_gortex_untrack_cli_output(
                true,
                "",
                "[gortex] untracked D:\\repo (config only)"
            ),
            UntrackCliOutcome::ConfigOnly
        );
        assert!(matches!(
            classify_gortex_untrack_cli_output(false, "", "Error: unknown flag: --confirm"),
            UntrackCliOutcome::UnsupportedFlagOrCmd(_)
        ));
        assert!(matches!(
            classify_gortex_untrack_cli_output(
                false,
                "",
                r#"Error: daemon does not track "D:\repo""#
            ),
            UntrackCliOutcome::Failed(_)
        ));
        assert_eq!(
            classify_gortex_untrack_cli_output(true, "", "repo is not tracked"),
            UntrackCliOutcome::NotTracked
        );
    }

    #[test]
    fn test_build_gortex_project_infos_and_db_detection() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let install_dir = std::env::temp_dir().join(format!(
            "edit_rust_db_detect_{}_{}",
            std::process::id(),
            nonce
        ));
        let sub_data = install_dir.join("data").join("nested");
        std::fs::create_dir_all(&sub_data).expect("create nested data dir");
        std::fs::write(sub_data.join("log.txt"), b"ok").expect("write non-db file");
        assert!(!has_gortex_database_files(&install_dir));
        std::fs::write(sub_data.join("graph.sqlite"), b"sqlite").expect("write sqlite file");
        assert!(has_gortex_database_files(&install_dir));
        let _ = std::fs::remove_dir_all(&install_dir);

        let daemon_projs = vec![
            GortexProjectInfo {
                path: "C:\\repo\\managed".to_string(),
                name: "managed".to_string(),
                status: "ready".to_string(),
                files: Some(10),
                nodes: Some(500),
                is_external: false,
                tracked: true,
                in_config: false,
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\ext".to_string(),
                name: "ext".to_string(),
                status: "ready".to_string(),
                files: Some(5),
                nodes: Some(200),
                is_external: false,
                tracked: true,
                in_config: false,
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\residual".to_string(),
                name: "residual".to_string(),
                status: "ready".to_string(),
                files: Some(3),
                nodes: Some(100),
                is_external: false,
                tracked: true,
                in_config: false,
                in_daemon: true,
                ..Default::default()
            },
        ];
        let config_paths = vec![
            "C:\\repo\\managed".to_string(),
            "C:\\repo\\ext".to_string(),
            "C:\\repo\\only-config".to_string(),
        ];
        let local_tracked = vec![
            "C:\\repo\\managed".to_string(),
            "C:\\repo\\stale-local".to_string(),
        ];

        let running_infos = build_gortex_project_infos(
            daemon_projs,
            &config_paths,
            &local_tracked,
            true,
            false,
            None,
        );
        let find_info = |path: &str| {
            running_infos
                .iter()
                .find(|i| i.path.eq_ignore_ascii_case(path))
                .expect(path)
        };

        let managed = find_info("C:\\repo\\managed");
        assert!(managed.tracked && managed.in_daemon && managed.in_config && !managed.is_external);
        assert_eq!(managed.status, "ready");

        let ext = find_info("C:\\repo\\ext");
        assert!(ext.tracked && ext.in_daemon && ext.in_config && ext.is_external);

        let only_config = find_info("C:\\repo\\only-config");
        assert!(only_config.tracked && !only_config.in_daemon && only_config.in_config && only_config.is_external);
        assert_eq!(only_config.status, "indexing");

        let residual = find_info("C:\\repo\\residual");
        assert!(residual.tracked && residual.in_daemon && !residual.in_config && residual.is_external);

        let stale = find_info("C:\\repo\\stale-local");
        assert!(!stale.tracked && !stale.in_daemon && !stale.in_config && !stale.is_external);
        assert_eq!(stale.status, "unindexed");

        // When stopped, config entries stay tracked with stopped status, and local-only stays untracked.
        let stopped_infos = build_gortex_project_infos(
            Vec::new(),
            &["C:\\repo\\managed".to_string()],
            &local_tracked,
            false,
            false,
            None,
        );
        let stopped_managed = stopped_infos
            .iter()
            .find(|i| i.path.eq_ignore_ascii_case("C:\\repo\\managed"))
            .unwrap();
        assert!(stopped_managed.tracked && stopped_managed.in_config && !stopped_managed.in_daemon);
        assert_eq!(stopped_managed.status, "stopped");

        let stopped_stale = stopped_infos
            .iter()
            .find(|i| i.path.eq_ignore_ascii_case("C:\\repo\\stale-local"))
            .unwrap();
        assert!(!stopped_stale.tracked && !stopped_stale.in_config && !stopped_stale.in_daemon);
        assert_eq!(stopped_stale.status, "unindexed");

        // Active track task promotes local-only entry to tracked + indexing.
        let active_task = GortexActiveTask {
            path: "C:\\repo\\stale-local".to_string(),
            action: "track".to_string(),
        };
        let tracking_infos = build_gortex_project_infos(
            Vec::new(),
            &[],
            &local_tracked,
            false,
            false,
            Some(&active_task),
        );
        let tracking_local = tracking_infos
            .iter()
            .find(|i| i.path.eq_ignore_ascii_case("C:\\repo\\stale-local"))
            .unwrap();
        assert!(tracking_local.tracked);
        assert_eq!(tracking_local.status, "indexing");

        // Startup phase alone must mark configured items as "starting" (not "indexing") and keep local-only untracked items as "unindexed".
        let starting_infos = build_gortex_project_infos(
            Vec::new(),
            &["C:\\repo\\managed".to_string()],
            &local_tracked,
            false,
            true,
            None,
        );
        let starting_managed = starting_infos
            .iter()
            .find(|i| i.path.eq_ignore_ascii_case("C:\\repo\\managed"))
            .unwrap();
        assert!(starting_managed.tracked && starting_managed.status == "starting");
        let starting_stale = starting_infos
            .iter()
            .find(|i| i.path.eq_ignore_ascii_case("C:\\repo\\stale-local"))
            .unwrap();
        assert!(!starting_stale.tracked && starting_stale.status == "unindexed");
    }

    #[test]
    fn test_classify_gortex_daemon_repo_status() {
        let missing = GortexDaemonTrackedRepo {
            missing: true,
            loading: true,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&missing), "missing");

        let loading = GortexDaemonTrackedRepo {
            loading: true,
            unloaded: true,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&loading), "indexing");

        let unloaded = GortexDaemonTrackedRepo {
            unloaded: true,
            index_degraded: true,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&unloaded), "unindexed");

        let degraded_flag = GortexDaemonTrackedRepo {
            index_degraded: true,
            files: 12,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&degraded_flag), "degraded");

        let degraded_err = GortexDaemonTrackedRepo {
            index_health_error: "parse error".to_string(),
            failed_files: 1,
            files: 10,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&degraded_err), "degraded");

        let empty = GortexDaemonTrackedRepo {
            files: 0,
            last_index_unix: 1700000000,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&empty), "empty");

        let ready = GortexDaemonTrackedRepo {
            files: 42,
            last_index_unix: 1700000000,
            ..Default::default()
        };
        assert_eq!(classify_gortex_daemon_repo_status(&ready), "ready");
    }

    #[test]
    fn test_gortex_bridge_mcp_entry_rewired() {
        use crate::tools::gortex::integrations::{
            gortex_bridge_mcp_entry, gortex_codex_mcp_entry, gortex_opencode_mcp_entry,
            gortex_platform_mcp_entry, update_codex_mcp_config_owned,
        };
        use crate::tools::gortex::ownership::{
            gortex_mcp_entry_looks_managed, gortex_opencode_entry_looks_managed,
        };
        use crate::tools::gortex::project_mcp::gortex_project_mcp_entry;

        let install_root = PathBuf::from(r"C:\TestGortex");
        let exe = r"C:\TestGortex\bin\gortex.exe";

        let ag = gortex_platform_mcp_entry("antigravity", exe, &install_root);
        let ag_args = ag["args"].as_array().unwrap();
        assert_eq!(ag_args[0], "gortex-bridge");
        assert!(ag_args.contains(&serde_json::json!("--gortex")));
        assert!(ag_args.contains(&serde_json::json!("antigravity")));
        assert!(gortex_mcp_entry_looks_managed(&ag));

        let codex = gortex_codex_mcp_entry(exe, &install_root);
        assert_eq!(codex["args"].as_array().unwrap()[0], "gortex-bridge");
        assert_eq!(codex["startup_timeout_sec"], 90);
        assert!(gortex_mcp_entry_looks_managed(&codex));

        let opencode = gortex_opencode_mcp_entry(exe, &install_root);
        let oc_cmd = opencode["command"].as_array().unwrap();
        assert_eq!(oc_cmd[1], "gortex-bridge");
        assert!(gortex_opencode_entry_looks_managed(&opencode));

        let proj_codex = gortex_project_mcp_entry("codex", exe, r"D:\repo\app", &install_root);
        let proj_args = proj_codex["args"].as_array().unwrap();
        assert_eq!(proj_args[0], "gortex-bridge");
        assert!(proj_args.contains(&serde_json::json!("--cwd")));
        assert!(proj_args.contains(&serde_json::json!(r"D:\repo\app")));
        assert_eq!(proj_codex["cwd"], r"D:\repo\app");
        assert!(gortex_mcp_entry_looks_managed(&proj_codex));

        // Check legacy direct "mcp" entries still count as managed during migration
        let legacy = serde_json::json!({
            "command": r"C:\TestGortex\bin\gortex.exe",
            "args": ["mcp"]
        });
        assert!(gortex_mcp_entry_looks_managed(&legacy));

        let _ = gortex_bridge_mcp_entry("cursor", exe, &install_root);
        let _ = update_codex_mcp_config_owned as fn(&str, &Path, bool) -> Result<bool, String>;
    }

    #[test]
    fn test_antigravity_project_mcp_disabled_and_legacy_cleanup() {
        use crate::tools::gortex::project_mcp::{
            cleanup_legacy_project_antigravity_mcp, gortex_project_mcp_config_path,
            gortex_register_project_mcp_for_single_agent,
        };
        use std::collections::BTreeMap;

        let base = std::env::temp_dir().join(format!(
            "gortex_ag_proj_cleanup_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let project_dir = base.join("sample_project");
        let install_root = base.join("install");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(&install_root).unwrap();

        assert_eq!(
            gortex_project_mcp_config_path("antigravity", &project_dir.to_string_lossy()),
            None
        );

        // Seed a legacy `.agents/mcp_config.json` containing gortex + another user server
        let legacy_dir = project_dir.join(".agents");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_file = legacy_dir.join("mcp_config.json");
        std::fs::write(
            &legacy_file,
            serde_json::to_string_pretty(&serde_json::json!({
                "mcpServers": {
                    "gortex": {
                        "command": r"C:\Old\gortex.exe",
                        "args": ["mcp"]
                    },
                    "custom-other": {
                        "command": "node",
                        "args": ["server.js"]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let mut available = BTreeMap::new();
        available.insert("antigravity".to_string(), true);

        let warnings = gortex_register_project_mcp_for_single_agent(
            &project_dir.to_string_lossy(),
            "antigravity",
            r"C:\Old\gortex.exe",
            &install_root,
            Some(&available),
        );
        assert!(warnings.is_empty(), "unexpected warnings: {:?}", warnings);

        let after: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&legacy_file).unwrap()).unwrap();
        assert!(after["mcpServers"].get("gortex").is_none());
        assert!(after["mcpServers"].get("custom-other").is_some());

        // Now test complete removal when gortex was the only entry
        std::fs::write(
            &legacy_file,
            serde_json::to_string_pretty(&serde_json::json!({
                "mcpServers": {
                    "gortex": {
                        "command": r"C:\Old\gortex.exe",
                        "args": ["mcp"]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(cleanup_legacy_project_antigravity_mcp(
            &project_dir.to_string_lossy(),
            &install_root
        )
        .unwrap());
        assert!(!legacy_file.exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_project_gortex_prompt_mcp_and_git_exclude_lifecycle() {
        use std::collections::BTreeMap;
        use crate::tools::gortex::integrations::{
            gortex_builtin_prompt_body, gortex_cursor_rule_path, upsert_gortex_cursor_prompt,
            upsert_gortex_prompt,
        };
        use crate::tools::gortex::project_mcp::{
            ensure_project_gortex_prompt_docs_with_cursor, gortex_project_dir,
            gortex_register_project_mcp_for_project, gortex_remove_project_mcp,
            inspect_project_gortex_status, remove_project_gortex_prompt_docs,
            sync_project_git_exclude, GORTEX_PROJECT_MCP_AGENTS,
        };
        use crate::tools::gortex::reconcile::{
            ensure_gortex_watch_config, remove_managed_gortex_yaml,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_project_lifecycle_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let project_dir = base.join("demo_app");
        let install_root = base.join("Gortex");
        std::fs::create_dir_all(project_dir.join(".git").join("info")).unwrap();
        std::fs::create_dir_all(project_dir.join("src")).unwrap();
        std::fs::write(project_dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(
            project_dir.join(".git").join("info").join("exclude"),
            "*.log\n",
        )
        .unwrap();
        std::fs::create_dir_all(&install_root).unwrap();

        let proj_str = project_dir.to_string_lossy().to_string();
        let exe_str = r"C:\Gortex\bin\gortex.exe";

        // 1. Seed v1.0.50 .gortex.yaml with deprecated excludes and verify seamless migration + clean removal
        std::fs::write(
            project_dir.join(".gortex.yaml"),
            "watch:\n  enabled: true\n  debounce_ms: 100\nsearch:\n  index_prose: true\nworkspace: default\nexclude:\n  - .gortex/\n  - /.github/copilot-instructions.md\n  - /.vscode/mcp.json\n  - /AGENTS.md\n",
        )
        .unwrap();
        assert!(ensure_gortex_watch_config(&proj_str).unwrap());
        let yaml_text = std::fs::read_to_string(project_dir.join(".gortex.yaml")).unwrap();
        for pat in [
            ".gortex/",
            "/.mcp.json",
            "/.cursor/mcp.json",
            "/.cursor/rules/gortex-workflow.mdc",
            "/.github/mcp.json",
            "/.codex/config.toml",
            "/.gemini/settings.json",
            "/opencode.json",
        ] {
            assert!(yaml_text.contains(pat), ".gortex.yaml missing exclude pattern: {}", pat);
        }
        assert!(!yaml_text.contains("/.github/copilot-instructions.md"));
        assert!(!yaml_text.contains("/.vscode/mcp.json"));
        assert!(!yaml_text.contains("/AGENTS.md"));
        assert!(!ensure_gortex_watch_config(&proj_str).unwrap());

        // 2. Seed v1.0.50 leftovers (root rule files, unavailable opencode/cursor MCP) and verify cleanup + gating
        std::fs::write(project_dir.join("AGENTS.md"), "Keep user project notes\n").unwrap();
        upsert_gortex_prompt(&project_dir.join("AGENTS.md"), gortex_builtin_prompt_body()).unwrap();
        upsert_gortex_prompt(&project_dir.join("CLAUDE.md"), gortex_builtin_prompt_body()).unwrap();
        upsert_gortex_prompt(&project_dir.join("GEMINI.md"), gortex_builtin_prompt_body()).unwrap();
        upsert_gortex_prompt(
            &project_dir.join(".github").join("copilot-instructions.md"),
            gortex_builtin_prompt_body(),
        )
        .unwrap();
        upsert_gortex_cursor_prompt(&gortex_cursor_rule_path(&proj_str), gortex_builtin_prompt_body())
            .unwrap();
        let mut partial_avail: BTreeMap<String, bool> = BTreeMap::new();
        for agent in GORTEX_PROJECT_MCP_AGENTS {
            partial_avail.insert((*agent).to_string(), true);
        }
        let m_seed = gortex_register_project_mcp_for_project(
            &proj_str,
            exe_str,
            &install_root,
            Some(&partial_avail),
        );
        assert!(m_seed.is_empty(), "seed mcp warnings: {:?}", m_seed);

        partial_avail.insert("cursor".to_string(), false);
        partial_avail.insert("opencode".to_string(), false);
        let p_warns_partial =
            ensure_project_gortex_prompt_docs_with_cursor(&proj_str, &install_root, false);
        assert!(p_warns_partial.is_empty(), "partial prompt warnings: {:?}", p_warns_partial);
        let m_warns_partial = gortex_register_project_mcp_for_project(
            &proj_str,
            exe_str,
            &install_root,
            Some(&partial_avail),
        );
        assert!(m_warns_partial.is_empty(), "partial mcp warnings: {:?}", m_warns_partial);

        // User notes in AGENTS.md preserved without Gortex block; pure Gortex rule files deleted
        let agents_after = std::fs::read_to_string(project_dir.join("AGENTS.md")).unwrap();
        assert!(agents_after.contains("Keep user project notes"));
        assert!(!agents_after.contains("code-manager:gortex:rules:start"));
        assert!(!project_dir.join("CLAUDE.md").exists());
        assert!(!project_dir.join("GEMINI.md").exists());
        assert!(!project_dir.join(".github").join("copilot-instructions.md").exists());
        assert!(!gortex_cursor_rule_path(&proj_str).exists());
        assert!(!project_dir.join("opencode.json").exists());
        assert!(!project_dir.join(".cursor").join("mcp.json").exists());
        assert!(!project_dir.join(".vscode").join("mcp.json").exists());
        let _ = std::fs::remove_file(project_dir.join("AGENTS.md"));

        // 3. Full available set writes .gortex/*.md + Cursor rule + all 6 project MCPs + clean exclude
        let all_avail: BTreeMap<String, bool> = GORTEX_PROJECT_MCP_AGENTS
            .iter()
            .map(|a| ((*a).to_string(), true))
            .collect();
        let p_warns = ensure_project_gortex_prompt_docs_with_cursor(&proj_str, &install_root, true);
        assert!(p_warns.is_empty(), "prompt warnings: {:?}", p_warns);
        let m_warns = gortex_register_project_mcp_for_project(
            &proj_str,
            exe_str,
            &install_root,
            Some(&all_avail),
        );
        assert!(m_warns.is_empty(), "mcp warnings: {:?}", m_warns);
        assert!(sync_project_git_exclude(&proj_str, false).unwrap());

        let gortex_dir = gortex_project_dir(&proj_str);
        assert!(gortex_dir.join(test_prompt_doc_name("required")).is_file());
        assert!(gortex_dir.join("search.md").is_file());
        assert!(gortex_cursor_rule_path(&proj_str).is_file());
        assert!(project_dir.join(".mcp.json").is_file());
        assert!(project_dir.join(".codex").join("config.toml").is_file());
        assert!(project_dir.join("opencode.json").is_file());
        assert!(!project_dir.join(".vscode").join("mcp.json").exists());
        assert!(!project_dir.join("AGENTS.md").exists());
        assert!(!project_dir.join("CLAUDE.md").exists());
        assert!(!project_dir.join("GEMINI.md").exists());
        assert!(!project_dir.join(".github").join("copilot-instructions.md").exists());

        let exclude_text =
            std::fs::read_to_string(project_dir.join(".git").join("info").join("exclude")).unwrap();
        assert!(exclude_text.contains("*.log"));
        assert!(exclude_text.contains(".gortex/"));
        assert!(exclude_text.contains("/.mcp.json"));
        assert!(exclude_text.contains("/opencode.json"));
        assert!(!exclude_text.contains("/AGENTS.md"));
        assert!(!exclude_text.contains("/.github/copilot-instructions.md"));
        assert!(!exclude_text.contains("/.vscode/mcp.json"));

        // 4. Status inspector sees .gortex prompt complete without root platform .md files
        let st = inspect_project_gortex_status(&proj_str);
        assert!(st.project_dir_exists);
        assert!(st.gortex_dir_exists);
        assert!(st.prompt_configured);
        assert!(st.prompt_complete);
        assert!(st.prompt_file_count >= 10);
        assert_eq!(st.rule_status_by_agent.get("cursor").copied(), Some((true, true)));
        assert!(st.project_mcp_configured);
        assert!(st.project_mcp_complete);
        assert_eq!(st.project_mcp_agents.len(), GORTEX_PROJECT_MCP_AGENTS.len());

        // 5. Re-ensure refreshes managed .md files; remove_mcp deletes by filename regardless of content
        std::fs::write(gortex_dir.join("search.md"), "user custom search notes\n").unwrap();
        std::fs::write(gortex_dir.join("custom-notes.md"), "unrelated user file\n").unwrap();
        let p_warns_2 = ensure_project_gortex_prompt_docs_with_cursor(&proj_str, &install_root, true);
        assert!(p_warns_2.is_empty());
        assert_ne!(
            std::fs::read_to_string(gortex_dir.join("search.md")).unwrap(),
            "user custom search notes\n"
        );
        assert_eq!(
            std::fs::read_to_string(gortex_dir.join("custom-notes.md")).unwrap(),
            "unrelated user file\n"
        );

        std::fs::write(gortex_dir.join("search.md"), "modified before remove\n").unwrap();
        let rm_mcp_warns = gortex_remove_project_mcp(exe_str, &proj_str, &install_root);
        assert!(rm_mcp_warns.is_empty(), "rm mcp warnings: {:?}", rm_mcp_warns);
        assert!(!project_dir.join(".mcp.json").exists());
        assert!(!project_dir.join(".codex").join("config.toml").exists());
        assert!(!project_dir.join("opencode.json").exists());

        let rm_doc_warns = remove_project_gortex_prompt_docs(&proj_str, &install_root, false);
        assert!(rm_doc_warns.is_empty());
        assert!(!gortex_cursor_rule_path(&proj_str).exists());
        assert!(!gortex_dir.join("search.md").exists());
        assert!(gortex_dir.join("custom-notes.md").is_file());

        // 6. Untrack purge removes .gortex/ dir, .gortex.yaml, and git exclude block without deleting project source
        let purge_warns = remove_project_gortex_prompt_docs(&proj_str, &install_root, true);
        assert!(purge_warns.is_empty());
        assert!(!gortex_dir.exists());
        assert!(remove_managed_gortex_yaml(&proj_str).unwrap());
        assert!(!project_dir.join(".gortex.yaml").exists());
        std::fs::write(
            project_dir.join(".gortex.yaml"),
            "watch:\n  enabled: true\n  debounce_ms: 100\nsearch:\n  index_prose: true\nworkspace: default\nexclude:\n  - .gortex/\n  - /.github/copilot-instructions.md\n  - /.vscode/mcp.json\n",
        )
        .unwrap();
        assert!(remove_managed_gortex_yaml(&proj_str).unwrap());
        assert!(!project_dir.join(".gortex.yaml").exists());
        assert!(sync_project_git_exclude(&proj_str, true).unwrap());
        let exclude_after =
            std::fs::read_to_string(project_dir.join(".git").join("info").join("exclude")).unwrap();
        assert!(exclude_after.contains("*.log"));
        assert!(!exclude_after.contains(".gortex/"));
        assert!(project_dir.join("src").join("main.rs").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_legacy_single_prompt_doc_cleanup_preserves_builtin_block() {
        use crate::tools::gortex::integrations::{
            cleanup_legacy_global_prompts, gortex_builtin_prompt_body, gortex_marked_block,
            has_legacy_global_prompt_artifacts, remove_gortex_prompt, upsert_gortex_prompt,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_global_prompt_cleanup_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install_root = base.join("Gortex");
        std::fs::create_dir_all(&install_root).unwrap();

        let legacy_single = install_root.join("gortex提示词.md");
        assert!(!has_legacy_global_prompt_artifacts(&install_root));
        std::fs::write(&legacy_single, "old monolithic prompt\n").unwrap();
        assert!(has_legacy_global_prompt_artifacts(&install_root));

        let global_prompt = base.join("AGENTS.md");
        std::fs::write(&global_prompt, "# Global User Rules\nStay concise.\n").unwrap();
        let builtin_body = gortex_builtin_prompt_body();
        assert!(builtin_body.contains(".gortex/使用gortex-mcp前必读内容.md"));
        assert!(builtin_body.contains("同会话免重复读取"));
        assert!(builtin_body.contains("UTF-8"));
        upsert_gortex_prompt(&global_prompt, builtin_body).unwrap();

        cleanup_legacy_global_prompts(&install_root);
        assert!(!legacy_single.exists());
        assert!(!has_legacy_global_prompt_artifacts(&install_root));

        let global_bytes = std::fs::read(&global_prompt).unwrap();
        assert!(gortex_marked_block(&global_bytes).is_some());
        let global_text = String::from_utf8(global_bytes).unwrap();
        assert!(global_text.contains("# Global User Rules"));
        assert!(global_text.contains(".gortex/使用gortex-mcp前必读内容.md"));

        assert!(remove_gortex_prompt(&global_prompt, "").unwrap());
        let stripped_text = std::fs::read_to_string(&global_prompt).unwrap();
        assert!(stripped_text.contains("# Global User Rules"));
        assert!(!stripped_text.contains("code-manager:gortex:rules:start"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_bridge_initialize_instructions_injection() {
        use crate::tools::gortex::bridge::{
            build_mcp_initialize_instructions, classify_outbound_mcp_rewrite,
            extract_initialize_request_id_key, inject_mcp_initialize_instructions,
            rewrite_mcp_tools_list_response, HandshakeRewriteKind,
        };

        let init_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        });
        assert_eq!(
            extract_initialize_request_id_key(&init_req),
            Some("1".to_string())
        );
        let discover_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "disc-1",
            "method": "server/discover",
            "params": {}
        });
        assert_eq!(
            classify_outbound_mcp_rewrite(&discover_req),
            Some(("\"disc-1\"".to_string(), HandshakeRewriteKind::Instructions))
        );
        let list_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        });
        assert_eq!(extract_initialize_request_id_key(&list_req), None);
        assert_eq!(
            classify_outbound_mcp_rewrite(&list_req),
            Some(("2".to_string(), HandshakeRewriteKind::ToolsList))
        );

        // Injects when instructions absent
        let resp_empty = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{}}}"#;
        let rewritten = inject_mcp_initialize_instructions(resp_empty).unwrap();
        let v: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        let inst = v["result"]["instructions"].as_str().unwrap();
        let expected_init = build_mcp_initialize_instructions(None);
        assert!(inst.contains(&format!(".gortex/{}", test_prompt_doc_name("required"))));
        assert!(inst.contains("UTF-8"));
        assert!(inst.contains("help"));
        if test_prompt_is_chinese() {
            assert!(inst.contains("Gortex MCP 强制使用引导"));
        } else {
            assert!(inst.contains("Gortex MCP mandatory guidance"));
        }
        assert_eq!(inst, expected_init);

        // Replaces conflicting upstream English instructions while preserving live state tail
        let resp_existing = r#"{"jsonrpc":"2.0","id":1,"result":{"instructions":"When Gortex can serve the step: MUST use Gortex MCP. explore(operation:\"localize\").\n\nLive state for this connection:\n- Tracked repositories (1): `edit-rust`.\n- Index status: ready."}}"#;
        let rewritten2 = inject_mcp_initialize_instructions(resp_existing).unwrap();
        let v2: serde_json::Value = serde_json::from_str(&rewritten2).unwrap();
        let inst2 = v2["result"]["instructions"].as_str().unwrap();
        assert!(!inst2.contains("When Gortex can serve the step"));
        assert!(inst2.starts_with(&expected_init));
        assert!(inst2.contains("Live state for this connection:"));

        // Idempotent when already replaced
        assert!(inject_mcp_initialize_instructions(&rewritten2).is_none());

        // Skips error responses
        let resp_err = r#"{"jsonrpc":"2.0","id":1,"result":{"isError":true}}"#;
        assert!(inject_mcp_initialize_instructions(resp_err).is_none());

        // Sanitizes tools/list: drops explore, strips view & analyze kind="help", rewrites descriptions
        let resp_tools = r#"{
            "jsonrpc":"2.0",
            "id":2,
            "result":{
                "tools":[
                    {"name":"explore","description":"Localize indexed code.","inputSchema":{"type":"object","properties":{"view":{"type":"object"}}}},
                    {"name":"search","description":"Search code.","inputSchema":{"type":"object","properties":{"operation":{"type":"string"},"view":{"type":"object"}}}},
                    {"name":"analyze","description":"Analyze graph.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","description":"Kind; omit to list kinds.","enum":["cycles","help"]},"view":{"type":"object"}}}}
                ]
            }
        }"#;
        let rewritten_tools = rewrite_mcp_tools_list_response(resp_tools).unwrap();
        let vt: serde_json::Value = serde_json::from_str(&rewritten_tools).unwrap();
        let tools_arr = vt["result"]["tools"].as_array().unwrap();
        assert_eq!(tools_arr.len(), 2);
        assert!(tools_arr.iter().all(|t| t["name"] != "explore"));
        let search_tool = tools_arr.iter().find(|t| t["name"] == "search").unwrap();
        let search_desc = search_tool["description"].as_str().unwrap();
        assert!(search_desc.contains(".gortex/search.md"));
        assert!(search_desc.contains("help"));
        if test_prompt_is_chinese() {
            assert!(search_desc.contains("避免与原生工具混用"));
        } else {
            assert!(search_desc.contains("avoid mixing with native tools"));
            assert!(search_desc.contains("explicit user confirmation in advance"));
        }
        assert!(search_tool["inputSchema"]["properties"].get("view").is_none());
        let analyze_tool = tools_arr.iter().find(|t| t["name"] == "analyze").unwrap();
        let kind_enum = analyze_tool["inputSchema"]["properties"]["kind"]["enum"].as_array().unwrap();
        assert!(!kind_enum.iter().any(|k| k == "help"));
        assert!(!analyze_tool["inputSchema"]["properties"]["kind"]["description"]
            .as_str()
            .unwrap()
            .contains("omit to list kinds"));
    }

    #[test]
    fn test_bridge_cwd_classification_no_first_repo_fallback() {
        use crate::tools::gortex::bridge::{
            collect_candidate_cwd, is_ambiguous_or_host_directory, is_cwd_covered_or_contained,
            is_host_program_directory, parse_bridge_args, path_is_same_or_inside,
        };

        let parsed = parse_bridge_args(&[
            "--gortex".to_string(),
            r"C:\Gortex\bin\gortex.exe".to_string(),
            "--agent".to_string(),
            "antigravity".to_string(),
        ]);
        assert_eq!(parsed.agent, "antigravity");
        assert_eq!(parsed.cwd, "");

        assert!(is_host_program_directory(Path::new(
            r"C:\Users\Admin\AppData\Local\Programs\antigravity"
        )));
        assert!(is_host_program_directory(Path::new(
            r"C:\Users\Admin\.codex"
        )));
        assert!(is_ambiguous_or_host_directory(Path::new(r"C:\")));

        let root = std::env::temp_dir().join(format!(
            "gortex_bridge_cwd_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("kwor-rust");
        let repo_sub = repo.join("src");
        let sibling = root.join("kwor-rust2");
        std::fs::create_dir_all(&repo_sub).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        assert!(path_is_same_or_inside(&repo_sub, &repo));
        assert!(!path_is_same_or_inside(&sibling, &repo));

        let tracked = vec![repo.to_string_lossy().to_string()];
        assert!(is_cwd_covered_or_contained(&repo, &tracked));
        assert!(is_cwd_covered_or_contained(&repo_sub, &tracked));
        // Parent folder containing tracked repos (ContainedReposScope)
        assert!(is_cwd_covered_or_contained(&root, &tracked));
        // Unrelated sibling must NOT match or fall back to tracked[0]
        assert!(!is_cwd_covered_or_contained(&sibling, &tracked));

        // Explicit missing path must NOT fall back to tracked repos
        let missing_dir = root.join("nonexistent-dir");
        assert!(!is_ambiguous_or_host_directory(&repo));
        assert!(is_ambiguous_or_host_directory(&missing_dir));

        let _ = collect_candidate_cwd as fn(&str) -> Option<PathBuf>;
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_bridge_unbound_enrichment_and_config_yaml() {
        use crate::tools::gortex::bridge::{
            classify_intercept_request, load_config_yaml_inventory,
            rewrite_unbound_jsonrpc_response, InterceptKind, InventoryRepo, TrackedInventory,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_bridge_cfg_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let cfg = base.join("config.yaml");
        std::fs::write(
            &cfg,
            r#"
active_project: stack
repos:
  - path: C:\EXEXX\edit-rust
    name: edit-rust
    workspace: default
    project: edit-rust
  - path: D:\kwor-rust\kwor-rust
    name: kwor-rust
    workspace: default
    project: kwor-rust
projects:
  stack:
    repos:
      - path: C:\EXEXX\edit-rust
        name: edit-rust
"#,
        )
        .unwrap();

        let inv = load_config_yaml_inventory(&cfg);
        assert_eq!(inv.active_project, "stack");
        assert_eq!(inv.repos.len(), 2);
        assert_eq!(inv.workspaces, vec!["default".to_string()]);
        assert_eq!(
            inv.projects.get("stack"),
            Some(&vec!["edit-rust".to_string()])
        );

        // Request classification checks
        let ws_repos_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": { "name": "workspace", "arguments": { "operation": "repos", "arguments": {} } }
        });
        assert_eq!(
            classify_intercept_request(&ws_repos_req),
            Some(("7".to_string(), InterceptKind::WorkspaceRepos))
        );

        let res_ws_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": "res-1",
            "method": "resources/read",
            "params": { "uri": "gortex://workspace" }
        });
        assert_eq!(
            classify_intercept_request(&res_ws_req),
            Some(("\"res-1\"".to_string(), InterceptKind::ResourceWorkspace))
        );

        // 1. JSON unbound response gets enriched
        let unbound_tool_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "result": {
                "content": [{ "type": "text", "text": r#"{"mode":"unbound","repos":[]}"# }]
            }
        }))
        .unwrap();
        let rewritten = rewrite_unbound_jsonrpc_response(
            &unbound_tool_resp,
            InterceptKind::WorkspaceRepos,
            None,
            || inv.clone(),
        )
        .expect("should rewrite unbound response");
        let parsed: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        let inner: serde_json::Value =
            serde_json::from_str(parsed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(inner["mode"], "unbound_global");
        assert_eq!(inner["global_scope"], true);
        assert_eq!(inner["repos"].as_array().unwrap().len(), 2);
        assert_eq!(inner["members"].as_array().unwrap().len(), 2);
        let note = inner["note"].as_str().unwrap_or("");
        assert!(!note.contains("workspace_admin.track"));
        assert!(!note.contains("track host_cwd"));

        // 2. TOON unbound response gets enriched cleanly too
        let toon_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 8,
            "result": {
                "content": [{ "type": "text", "text": "mode: unbound\nrepos[0]:\n" }]
            }
        }))
        .unwrap();
        let rewritten_toon = rewrite_unbound_jsonrpc_response(
            &toon_resp,
            InterceptKind::WorkspaceInfo,
            Some(r"D:\untracked\scratch"),
            || TrackedInventory {
                repos: vec![InventoryRepo {
                    name: "kwor-rust".to_string(),
                    path: r"D:\kwor-rust\kwor-rust".to_string(),
                    workspace: Some("default".to_string()),
                    project: Some("kwor-rust".to_string()),
                    state: Some("ready".to_string()),
                }],
                projects: Default::default(),
                active_project: String::new(),
                workspaces: vec!["default".to_string()],
            },
        )
        .expect("should rewrite TOON unbound");
        let parsed_toon: serde_json::Value = serde_json::from_str(&rewritten_toon).unwrap();
        let inner_toon: serde_json::Value =
            serde_json::from_str(parsed_toon["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(inner_toon["mode"], "unbound_global");
        assert_eq!(inner_toon["host_cwd"], r"D:\untracked\scratch");
        assert_eq!(inner_toon["members"][0]["name"], "kwor-rust");

        // 3. Unresolved workspace resource gets enriched
        let res_ws_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": "res-1",
            "result": {
                "contents": [{
                    "uri": "gortex://workspace",
                    "mimeType": "application/json",
                    "text": r#"{"mode":"workspace","repos":[],"workspace":"\u0000gortex-unresolved-workspace:C:\\Programs\\antigravity"}"#
                }]
            }
        }))
        .unwrap();
        let rewritten_res = rewrite_unbound_jsonrpc_response(
            &res_ws_resp,
            InterceptKind::ResourceWorkspace,
            None,
            || inv.clone(),
        )
        .expect("should rewrite unresolved resource");
        let parsed_res: serde_json::Value = serde_json::from_str(&rewritten_res).unwrap();
        let inner_res: serde_json::Value =
            serde_json::from_str(parsed_res["result"]["contents"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(inner_res["mode"], "unbound_global");
        assert_eq!(inner_res["repos"].as_array().unwrap().len(), 2);

        // 4. Real bound workspace with repos MUST pass through untouched
        let bound_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "result": {
                "content": [{ "type": "text", "text": r#"{"mode":"workspace","workspace":"default","repos":["kwor-rust"]}"# }]
            }
        }))
        .unwrap();
        assert!(rewrite_unbound_jsonrpc_response(
            &bound_resp,
            InterceptKind::WorkspaceRepos,
            None,
            || inv.clone()
        )
        .is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_bridge_win_af_unix_probe_loopback() {
        use crate::tools::gortex::bridge::query_daemon_probe;
        use windows_sys::Win32::Networking::WinSock::{
            accept, bind, closesocket, listen, recv, send, socket, WSAStartup, AF_UNIX,
            INVALID_SOCKET, SOCKADDR_UN, SOCKET_ERROR, SOCK_STREAM, WSADATA,
        };

        let sock_path = std::env::temp_dir().join(format!(
            "gortex_bridge_afunix_{}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&sock_path);
        let path_str = sock_path.to_string_lossy().to_string();
        let path_bytes = path_str.as_bytes();
        assert!(path_bytes.len() < 108);

        unsafe {
            let mut wsa: WSADATA = std::mem::zeroed();
            assert_eq!(WSAStartup(0x0202, &mut wsa), 0);

            let listener = socket(AF_UNIX as i32, SOCK_STREAM, 0);
            assert_ne!(listener, INVALID_SOCKET);

            let mut addr: SOCKADDR_UN = std::mem::zeroed();
            addr.sun_family = AF_UNIX;
            for (i, &b) in path_bytes.iter().enumerate() {
                addr.sun_path[i] = b as _;
            }
            assert_ne!(
                bind(
                    listener,
                    (&addr as *const SOCKADDR_UN).cast(),
                    std::mem::size_of::<SOCKADDR_UN>() as i32,
                ),
                SOCKET_ERROR
            );
            assert_ne!(listen(listener, 1), SOCKET_ERROR);

            let server_handle = std::thread::spawn(move || {
                let client = accept(listener, std::ptr::null_mut(), std::ptr::null_mut());
                assert_ne!(client, INVALID_SOCKET);

                let mut buf = [0u8; 4096];
                let mut acc = Vec::new();
                loop {
                    let n = recv(client, buf.as_mut_ptr(), buf.len() as i32, 0);
                    assert!(n > 0);
                    acc.extend_from_slice(&buf[..n as usize]);
                    if acc.contains(&b'\n') {
                        break;
                    }
                }
                let ack = b"{\"ok\":true,\"session_id\":\"s-test\"}\n";
                assert!(send(client, ack.as_ptr(), ack.len() as i32, 0) > 0);

                acc.clear();
                loop {
                    let n = recv(client, buf.as_mut_ptr(), buf.len() as i32, 0);
                    assert!(n > 0);
                    acc.extend_from_slice(&buf[..n as usize]);
                    if acc.contains(&b'\n') {
                        break;
                    }
                }
                let probe_resp = b"{\"ok\":true,\"result\":{\"version\":\"v0.64.11\",\"tracked_repos\":[{\"path\":\"D:\\\\kwor-rust\\\\kwor-rust\",\"prefix\":\"kwor-rust\",\"workspace\":\"default\",\"state\":\"ready\"}]}}\n";
                assert!(send(client, probe_resp.as_ptr(), probe_resp.len() as i32, 0) > 0);

                let _ = closesocket(client);
                let _ = closesocket(listener);
            });

            let probe = query_daemon_probe(&sock_path).expect("AF_UNIX probe must succeed");
            assert_eq!(probe.tracked_repos.len(), 1);
            assert_eq!(probe.tracked_repos[0].prefix, "kwor-rust");
            assert_eq!(probe.tracked_repos[0].workspace, "default");
            assert_eq!(probe.tracked_repos[0].state, "ready");

            server_handle.join().unwrap();
        }

        let _ = std::fs::remove_file(&sock_path);
    }

    #[test]
    fn test_jsonc_safety_and_opencode_project_schema() {
        use crate::tools::gortex::integrations::parse_jsonc_value;
        use crate::tools::gortex::project_mcp::{
            gortex_project_mcp_entry, update_project_json_mcp_config_owned,
            update_project_opencode_mcp_config_owned,
        };

        let base = std::env::temp_dir().join(format!("gortex_jsonc_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project_dir = base.join("proj");
        let install_root = base.join("Gortex");
        std::fs::create_dir_all(project_dir.join(".vscode")).unwrap();
        std::fs::create_dir_all(&install_root).unwrap();

        let proj_str = project_dir.to_string_lossy().to_string();
        let exe_str = r"C:\Gortex\bin\gortex.exe";

        // 1. OpenCode entry directly includes `cwd` per latest schema
        let oc_entry = gortex_project_mcp_entry("opencode", exe_str, &proj_str, &install_root);
        assert_eq!(oc_entry["type"], "local");
        assert_eq!(oc_entry["cwd"], proj_str);
        assert!(oc_entry["environment"].is_object());

        // 2. JSONC comments, trailing commas, and URLs in `.vscode/mcp.json` are preserved without wiping
        let vscode_cfg = project_dir.join(".vscode").join("mcp.json");
        std::fs::write(
            &vscode_cfg,
            "{\n  // VS Code local servers\n  \"servers\": {\n    \"custom\": {\n      \"type\": \"http\",\n      \"url\": \"https://example.com/mcp//v1\",\n    },\n  },\n}\n",
        )
        .unwrap();
        assert!(update_project_json_mcp_config_owned(
            "vscode",
            &proj_str,
            exe_str,
            &install_root,
            false
        )
        .unwrap());
        let after_reg =
            parse_jsonc_value(&std::fs::read_to_string(&vscode_cfg).unwrap()).unwrap();
        assert_eq!(
            after_reg["servers"]["custom"]["url"],
            "https://example.com/mcp//v1"
        );
        assert!(after_reg["servers"]["gortex"].is_object());

        assert!(update_project_json_mcp_config_owned(
            "vscode",
            &proj_str,
            exe_str,
            &install_root,
            true
        )
        .unwrap());
        let after_rm =
            parse_jsonc_value(&std::fs::read_to_string(&vscode_cfg).unwrap()).unwrap();
        assert!(after_rm["servers"].get("gortex").is_none());
        assert!(after_rm["servers"]["custom"].is_object());

        // 3. Corrupted `opencode.json` MUST return Err instead of wiping file
        let oc_cfg = project_dir.join("opencode.json");
        let broken = "{ \"mcp\": { \"user-server\": { broken json";
        std::fs::write(&oc_cfg, broken).unwrap();
        let err = update_project_opencode_mcp_config_owned(&proj_str, exe_str, &install_root, false)
            .unwrap_err();
        assert!(err.contains("解析 OpenCode 项目配置失败"));
        assert_eq!(std::fs::read_to_string(&oc_cfg).unwrap(), broken);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_codex_project_toml_ownership_guard_and_runtime_check() {
        use crate::tools::gortex::project_mcp::{
            inspect_project_gortex_status_for_root, update_project_codex_mcp_config_owned,
        };

        let base = std::env::temp_dir().join(format!("gortex_codex_guard_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let project_dir = base.join("proj");
        let install_root = base.join("Gortex");
        let other_root = base.join("OtherGortex");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::create_dir_all(&install_root).unwrap();
        std::fs::create_dir_all(&other_root).unwrap();

        let proj_str = project_dir.to_string_lossy().to_string();
        let exe_str = r"C:\Gortex\bin\gortex.exe";

        assert!(update_project_codex_mcp_config_owned(&proj_str, exe_str, &install_root, false).unwrap());
        let cfg_path = project_dir.join(".codex").join("config.toml");
        let content = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(content.starts_with("[mcp_servers.gortex]"));
        let parsed: toml::Value = toml::from_str(&content).expect("valid codex project toml");
        assert_eq!(
            parsed["mcp_servers"]["gortex"]["cwd"].as_str(),
            Some(proj_str.as_str())
        );

        let st_match = inspect_project_gortex_status_for_root(&proj_str, Some(&install_root), Some(exe_str));
        assert!(st_match.project_mcp_configured);
        // Other install root detects stale GORTEX_DAEMON_SOCKET
        let st_stale = inspect_project_gortex_status_for_root(&proj_str, Some(&other_root), Some(exe_str));
        assert!(st_stale.project_mcp_configured);
        assert!(!st_stale.project_mcp_complete);

        // User replaces [mcp_servers.gortex] with a custom server -> ownership guard blocks overwrite & remove
        std::fs::write(
            &cfg_path,
            "[mcp_servers.gortex]\r\ncommand = \"npx\"\r\nargs = [\"-y\", \"custom-server\"]\r\n",
        )
        .unwrap();
        assert!(update_project_codex_mcp_config_owned(&proj_str, exe_str, &install_root, false).is_err());
        assert!(update_project_codex_mcp_config_owned(&proj_str, exe_str, &install_root, true).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_bridge_load_tracked_inventory_merges_projects_json() {
        use crate::tools::gortex::bridge::load_tracked_inventory;

        let base = std::env::temp_dir().join(format!("gortex_inv_merge_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cfg_root = base.join("config");
        std::fs::create_dir_all(cfg_root.join("gortex")).unwrap();

        let cfg_yaml = cfg_root.join("gortex").join("config.yaml");
        std::fs::write(
            &cfg_yaml,
            "repos:\n  - path: D:\\repo\\alpha\n    name: alpha\n    workspace: default\n",
        )
        .unwrap();
        std::fs::write(
            cfg_root.join("projects.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "projects": [r"D:\repo\alpha", r"D:\repo\beta"]
            }))
            .unwrap(),
        )
        .unwrap();

        let inv = load_tracked_inventory(None, &cfg_yaml, true);
        let paths: Vec<String> = inv.repos.into_iter().map(|r| r.path).collect();
        assert!(paths.iter().any(|p| p.eq_ignore_ascii_case(r"D:\repo\alpha")));
        assert!(paths.iter().any(|p| p.eq_ignore_ascii_case(r"D:\repo\beta")));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_codex_global_limits_skips_when_config_missing() {
        use crate::tools::gortex::integrations::ensure_codex_global_limits_at_path;

        let base = std::env::temp_dir().join(format!(
            "gortex_codex_missing_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let missing_cfg = base.join(".codex").join("config.toml");

        let changed = ensure_codex_global_limits_at_path(&missing_cfg).expect("missing skips cleanly");
        assert!(!changed);
        assert!(!missing_cfg.exists());
        assert!(!base.join(".codex").exists());
    }

    #[test]
    fn test_codex_global_limits_inserts_before_first_table_and_is_idempotent() {
        use crate::tools::gortex::integrations::{
            CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES, CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT,
            ensure_codex_global_limits_at_path,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_codex_insert_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.toml");

        let initial = concat!(
            "# Existing comment\n",
            "[mcp_servers.gortex]\n",
            "command = \"gortex.exe\"\n",
            "\n",
            "[projects.'C:\\repo']\n",
            "trust_level = \"trusted\"\n"
        );
        std::fs::write(&cfg, initial).unwrap();

        let changed = ensure_codex_global_limits_at_path(&cfg).expect("insert limits");
        assert!(changed);

        let updated = std::fs::read_to_string(&cfg).unwrap();
        let parsed: toml::Value = toml::from_str(&updated).expect("valid TOML after insert");
        assert_eq!(
            parsed
                .get("tool_output_token_limit")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            parsed
                .get("project_doc_max_bytes")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );
        assert_eq!(
            parsed
                .get("mcp_servers")
                .and_then(|m| m.get("gortex"))
                .and_then(|g| g.get("command"))
                .and_then(|c| c.as_str()),
            Some("gortex.exe")
        );
        assert!(updated.contains("# Existing comment"));

        // Second run must be a no-op
        let changed_again = ensure_codex_global_limits_at_path(&cfg).expect("idempotent");
        assert!(!changed_again);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_codex_global_limits_updates_mismatched_values_preserves_bom_crlf_and_comments() {
        use crate::tools::gortex::integrations::{
            CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES, CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT,
            ensure_codex_global_limits_at_path,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_codex_update_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.toml");

        let initial = concat!(
            "\u{feff}# User header comment\r\n",
            "# tool_output_token_limit = 1\r\n",
            "model = \"gpt-5-codex\"\r\n",
            "tool_output_token_limit = 50000 # inline comment\r\n",
            "tool_output_token_limit = 12345\r\n",
            "project_doc_max_bytes = 32768\r\n",
            "approval_policies = [\r\n",
            "  \"on-request\",\r\n",
            "]\r\n",
            "\r\n",
            "[mcp_servers.other]\r\n",
            "tool_output_token_limit = 999\r\n"
        );
        std::fs::write(&cfg, initial).unwrap();

        let changed = ensure_codex_global_limits_at_path(&cfg).expect("update mismatched");
        assert!(changed);

        let updated = std::fs::read_to_string(&cfg).unwrap();
        assert!(updated.starts_with('\u{feff}'), "BOM should be preserved");
        assert!(
            updated.contains("\r\n") && !updated.replace("\r\n", "").contains('\n'),
            "CRLF line endings should be preserved"
        );
        assert!(updated.contains("# User header comment"));
        assert!(updated.contains("# tool_output_token_limit = 1"));
        assert!(updated.contains("# inline comment"));

        let parsed: toml::Value =
            toml::from_str(updated.trim_start_matches('\u{feff}')).expect("valid TOML after update");
        assert_eq!(
            parsed
                .get("tool_output_token_limit")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            parsed
                .get("project_doc_max_bytes")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );
        assert_eq!(
            parsed
                .get("mcp_servers")
                .and_then(|m| m.get("other"))
                .and_then(|o| o.get("tool_output_token_limit"))
                .and_then(|v| v.as_integer()),
            Some(999),
            "Scoped section keys must not be touched"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_reconcile_codex_global_limits_monitors_and_restores_with_snapshot() {
        use crate::tools::gortex::integrations::{
            CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES, CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT,
        };
        use std::sync::Mutex;
        use std::time::SystemTime;

        let base = std::env::temp_dir().join(format!(
            "gortex_codex_reconcile_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.toml");
        let snapshot: Mutex<Option<(SystemTime, u64)>> = Mutex::new(None);

        // 1. Missing file -> skips cleanly, snapshot stays None
        assert!(!reconcile_codex_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(snapshot.lock().unwrap().is_none());
        assert!(!cfg.exists());

        // 2. File appears without limits -> populated and snapshot cached
        std::fs::write(&cfg, "model = \"gpt-5-codex\"\n").unwrap();
        assert!(reconcile_codex_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(snapshot.lock().unwrap().is_some());

        // 3. Unchanged -> short-circuits cleanly
        assert!(!reconcile_codex_global_limits_at_path(&cfg, &snapshot).unwrap());

        // 4. External modification changes value & size -> restored automatically
        std::fs::write(&cfg, "model = \"gpt-5-codex\"\ntool_output_token_limit = 999\n").unwrap();
        assert!(reconcile_codex_global_limits_at_path(&cfg, &snapshot).unwrap());
        let restored: toml::Value =
            toml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(
            restored
                .get("tool_output_token_limit")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            restored
                .get("project_doc_max_bytes")
                .and_then(|v| v.as_integer()),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );

        // 5. External deletion -> does not recreate, clears snapshot
        std::fs::remove_file(&cfg).unwrap();
        assert!(!reconcile_codex_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(!cfg.exists());
        assert!(snapshot.lock().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_mcp_patrol_switch_gating_and_low_overhead_healing() {
        use crate::tools::gortex::integrations::{
            ensure_codex_global_limits_at_path, gortex_cursor_rule_path,
            update_codex_mcp_config_owned_at_path, update_json_mcp_config_owned_at_path,
            CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES, CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT,
        };
        use crate::tools::gortex::project_mcp::{
            gortex_project_dir, gortex_project_mcp_config_path, gortex_remove_project_mcp,
            remove_project_gortex_prompt_docs, sync_project_git_exclude,
        };
        use crate::tools::gortex::reconcile::{
            GlobalMcpPatrolTarget, GlobalPromptPatrolTarget, ProjectMcpPatrolTarget,
        };
        use std::sync::Mutex;
        use std::time::SystemTime;

        let base = std::env::temp_dir().join(format!(
            "gortex_patrol_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);

        let install_root = base.join("Gortex");
        let home_dir = base.join("home");
        let project_dir = base.join("tracked_app");
        std::fs::create_dir_all(&install_root).unwrap();
        std::fs::create_dir_all(home_dir.join(".codex")).unwrap();
        std::fs::create_dir_all(project_dir.join(".git").join("info")).unwrap();
        std::fs::write(project_dir.join(".git").join("info").join("exclude"), "*.tmp\n").unwrap();

        let exe_str = r"C:\Gortex\bin\gortex.exe";
        let proj_str = project_dir.to_string_lossy().to_string();
        let codex_cfg = home_dir.join(".codex").join("config.toml");
        std::fs::write(&codex_cfg, "model = \"gpt-5-codex\"\n").unwrap();

        let global_mcp_paths: Vec<(&str, PathBuf)> = vec![
            ("codex", codex_cfg.clone()),
            ("claude", home_dir.join(".claude.json")),
            ("cursor", home_dir.join(".cursor").join("mcp.json")),
            ("copilot", home_dir.join(".copilot").join("mcp-config.json")),
            ("opencode", home_dir.join(".config").join("opencode").join("opencode.json")),
            ("antigravity", home_dir.join(".gemini").join("config").join("mcp_config.json")),
            ("gemini", home_dir.join(".gemini").join("settings.json")),
        ];
        let global_prompt_paths: Vec<PathBuf> = vec![
            home_dir.join(".codex").join("AGENTS.md"),
            home_dir.join(".claude").join("CLAUDE.md"),
            home_dir.join(".copilot").join("copilot-instructions.md"),
            home_dir.join(".config").join("opencode").join("AGENTS.md"),
            home_dir.join(".gemini").join("GEMINI.md"),
        ];

        let make_targets = |enabled: bool| {
            let mcps: Vec<GlobalMcpPatrolTarget> = global_mcp_paths
                .iter()
                .map(|(a, p)| GlobalMcpPatrolTarget {
                    agent: (*a).to_string(),
                    config_path: p.clone(),
                    enabled,
                    available: true,
                })
                .collect();
            let prompts: Vec<GlobalPromptPatrolTarget> = global_prompt_paths
                .iter()
                .map(|p| GlobalPromptPatrolTarget {
                    path: p.clone(),
                    active: enabled,
                })
                .collect();
            let projs = vec![ProjectMcpPatrolTarget {
                project_path: proj_str.clone(),
                enabled,
            }];
            (mcps, prompts, projs)
        };

        let mut snapshots = McpPatrolSnapshots::default();
        let codex_snap: Mutex<Option<(SystemTime, u64)>> = Mutex::new(None);

        // 1. All switches disabled: MCP patrol is inert, while Codex 2 global limit params still work
        let (off_mcps, off_prompts, off_projs) = make_targets(false);
        let off_outcome = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &off_projs,
            &off_mcps,
            &off_prompts,
            &mut snapshots,
        );
        assert_eq!(off_outcome.healed_global, 0);
        assert_eq!(off_outcome.healed_projects, 0);
        assert!(!home_dir.join(".claude.json").exists());
        assert!(!gortex_project_dir(&proj_str).exists());
        assert!(!project_dir.join(".gortex.yaml").exists());

        assert!(reconcile_codex_global_limits_at_path(&codex_cfg, &codex_snap).unwrap());
        let parsed_codex_off: toml::Value =
            toml::from_str(&std::fs::read_to_string(&codex_cfg).unwrap()).unwrap();
        assert_eq!(
            parsed_codex_off["tool_output_token_limit"].as_integer(),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            parsed_codex_off["project_doc_max_bytes"].as_integer(),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );
        assert!(parsed_codex_off.get("mcp_servers").is_none());

        // 2. All switches enabled & available: heals all 7 platforms, global prompts, .gortex/, .gortex.yaml, project MCPs, git exclude
        let (on_mcps, on_prompts, on_projs) = make_targets(true);
        let on_outcome = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &on_projs,
            &on_mcps,
            &on_prompts,
            &mut snapshots,
        );
        assert!(on_outcome.healed_global >= 12, "outcome: {:?}", on_outcome);
        assert!(on_outcome.healed_projects >= 8, "outcome: {:?}", on_outcome);
        assert!(on_outcome.watch_changed);
        for (_, p) in &global_mcp_paths {
            assert!(p.is_file(), "missing global mcp file: {}", p.display());
        }
        for p in &global_prompt_paths {
            assert!(p.is_file(), "missing global prompt file: {}", p.display());
        }
        assert!(gortex_project_dir(&proj_str)
            .join(test_prompt_doc_name("required"))
            .is_file());
        assert!(project_dir.join(".gortex.yaml").is_file());
        assert!(gortex_cursor_rule_path(&proj_str).is_file());
        assert!(project_dir.join(".mcp.json").is_file());
        assert!(project_dir.join("opencode.json").is_file());

        // 3. Steady state: 2nd tick heals nothing
        let steady = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &on_projs,
            &on_mcps,
            &on_prompts,
            &mut snapshots,
        );
        assert_eq!(steady.healed_global, 0);
        assert_eq!(steady.healed_projects, 0);
        assert!(!steady.watch_changed);

        // 4. Content changes without removing gortex entry/markers are preserved ("不需要核对文件内容")
        let search_doc = gortex_project_dir(&proj_str).join("search.md");
        std::fs::write(&search_doc, "custom user note\n").unwrap();
        let agents_md = home_dir.join(".codex").join("AGENTS.md");
        let agents_edited = std::fs::read_to_string(&agents_md)
            .unwrap()
            .replace("UTF-8", "CUSTOM_MARKER_KEPT");
        std::fs::write(&agents_md, agents_edited).unwrap();
        let proj_mcp = gortex_project_mcp_config_path("claude", &proj_str).unwrap();
        let mut proj_mcp_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&proj_mcp).unwrap()).unwrap();
        proj_mcp_json["mcpServers"]["other"] = json!({"command": "node"});
        std::fs::write(&proj_mcp, serde_json::to_string_pretty(&proj_mcp_json).unwrap()).unwrap();

        let no_overwrite = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &on_projs,
            &on_mcps,
            &on_prompts,
            &mut snapshots,
        );
        assert_eq!(no_overwrite.healed_global, 0);
        assert_eq!(no_overwrite.healed_projects, 0);
        assert_eq!(std::fs::read_to_string(&search_doc).unwrap(), "custom user note\n");
        assert!(std::fs::read_to_string(&agents_md)
            .unwrap()
            .contains("CUSTOM_MARKER_KEPT"));
        assert!(serde_json::from_str::<serde_json::Value>(
            &std::fs::read_to_string(&proj_mcp).unwrap()
        )
        .unwrap()["mcpServers"]
            .get("other")
            .is_some());

        // 5. External deletions (entire file, single .md, .gortex.yaml, gortex entry inside codex toml) auto-heal
        std::fs::remove_file(home_dir.join(".cursor").join("mcp.json")).unwrap();
        std::fs::remove_file(home_dir.join(".gemini").join("GEMINI.md")).unwrap();
        std::fs::remove_file(&search_doc).unwrap();
        std::fs::remove_file(project_dir.join(".gortex.yaml")).unwrap();
        std::fs::remove_file(project_dir.join("opencode.json")).unwrap();
        // Strip [mcp_servers.gortex] from Codex config while keeping its 2 size limits
        update_codex_mcp_config_owned_at_path(&codex_cfg, exe_str, &install_root, true).unwrap();
        assert!(ensure_codex_global_limits_at_path(&codex_cfg).is_ok());

        let healed = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &on_projs,
            &on_mcps,
            &on_prompts,
            &mut snapshots,
        );
        assert!(healed.healed_global >= 3, "healed: {:?}", healed);
        assert!(healed.healed_projects >= 2, "healed: {:?}", healed);
        assert!(healed.watch_changed);
        assert!(home_dir.join(".cursor").join("mcp.json").is_file());
        assert!(home_dir.join(".gemini").join("GEMINI.md").is_file());
        assert!(search_doc.is_file());
        assert!(project_dir.join(".gortex.yaml").is_file());
        assert!(project_dir.join("opencode.json").is_file());
        let codex_restored: toml::Value =
            toml::from_str(&std::fs::read_to_string(&codex_cfg).unwrap()).unwrap();
        assert!(codex_restored["mcp_servers"].get("gortex").is_some());
        assert_eq!(
            codex_restored["tool_output_token_limit"].as_integer(),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            codex_restored["project_doc_max_bytes"].as_integer(),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );

        // 6. Clean removal deletes empty global JSONs, all project files, and preserves Codex limits
        assert!(update_json_mcp_config_owned_at_path(
            "cursor",
            &home_dir.join(".cursor").join("mcp.json"),
            exe_str,
            &install_root,
            true
        )
        .unwrap());
        assert!(!home_dir.join(".cursor").join("mcp.json").exists());
        assert!(!home_dir.join(".cursor").exists());

        assert!(update_codex_mcp_config_owned_at_path(&codex_cfg, exe_str, &install_root, true).unwrap());
        let codex_after_remove: toml::Value =
            toml::from_str(&std::fs::read_to_string(&codex_cfg).unwrap()).unwrap();
        assert!(codex_after_remove.get("mcp_servers").is_none());
        assert_eq!(
            codex_after_remove["tool_output_token_limit"].as_integer(),
            Some(CODEX_GLOBAL_TOOL_OUTPUT_TOKEN_LIMIT as i64)
        );
        assert_eq!(
            codex_after_remove["project_doc_max_bytes"].as_integer(),
            Some(CODEX_GLOBAL_PROJECT_DOC_MAX_BYTES as i64)
        );

        assert!(gortex_remove_project_mcp(exe_str, &proj_str, &install_root).is_empty());
        assert!(remove_project_gortex_prompt_docs(&proj_str, &install_root, true).is_empty());
        assert!(remove_managed_gortex_yaml(&proj_str).unwrap());
        assert!(sync_project_git_exclude(&proj_str, true).unwrap());
        assert!(!gortex_project_dir(&proj_str).exists());
        assert!(!project_dir.join(".gortex.yaml").exists());
        assert!(!project_dir.join("opencode.json").exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_evaluate_managed_db_reconciliation_pending_and_auto_adopt() {
        use crate::tools::gortex::reconcile::{
            evaluate_managed_db_reconciliation, ManagedDbReconcileInput,
        };
        use crate::tools::gortex::types::{
            GortexCheckoutRemoval, GortexPendingTask, GortexProjectInfo, GortexRepoCheckout,
            GortexRepoFamily, GortexStoreRepoEntry,
        };

        let existing_dirs = [
            "C:\\repo\\still-indexing",
            "C:\\repo\\track-done",
            "C:\\repo\\empty-done",
            "C:\\repo\\external-ready",
            "C:\\repo\\external-indexing",
            "C:\\repo\\being-untracked",
            "C:\\repo\\already-tracked",
        ];
        let dir_exists = |p: &str| existing_dirs.iter().any(|d| d.eq_ignore_ascii_case(p));

        let tracked_projects = vec!["C:\\repo\\already-tracked".to_string()];
        let store_repos = vec![
            GortexStoreRepoEntry {
                path: "C:\\repo\\already-tracked".to_string(),
                indexed: true,
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\track-done".to_string(),
                indexed: true,
                stale: true, // stale git head must still count as indexed in store
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\still-indexing".to_string(),
                indexed: false,
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\external-ready".to_string(),
                indexed: true,
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\external-indexing".to_string(),
                indexed: false,
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\being-untracked".to_string(),
                indexed: true,
                ..Default::default()
            },
            GortexStoreRepoEntry {
                path: "C:\\repo\\missing-disk-dir".to_string(),
                indexed: true,
                ..Default::default()
            },
        ];

        let daemon_projs = vec![
            GortexProjectInfo {
                path: "C:\\repo\\still-indexing".to_string(),
                status: "indexing".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\track-done".to_string(),
                status: "ready".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\empty-done".to_string(),
                status: "empty".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\external-ready".to_string(),
                status: "ready".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: "C:\\repo\\external-indexing".to_string(),
                status: "indexing".to_string(),
                in_daemon: true,
                ..Default::default()
            },
        ];

        let families = vec![GortexRepoFamily {
            checkouts: vec![
                GortexRepoCheckout {
                    root_path: "C:/repo/track-done".to_string(),
                    state: "checkout_ready".to_string(),
                    coordinator_live: false,
                    removal: GortexCheckoutRemoval { running: false },
                },
                GortexRepoCheckout {
                    root_path: "C:/repo/still-indexing".to_string(),
                    state: "checkout_ready".to_string(),
                    coordinator_live: true,
                    removal: GortexCheckoutRemoval { running: false },
                },
                GortexRepoCheckout {
                    root_path: "C:/repo/external-ready".to_string(),
                    state: "checkout_ready".to_string(),
                    coordinator_live: false,
                    removal: GortexCheckoutRemoval { running: false },
                },
                GortexRepoCheckout {
                    root_path: "C:/repo/being-untracked".to_string(),
                    state: "checkout_ready".to_string(),
                    coordinator_live: false,
                    removal: GortexCheckoutRemoval { running: true },
                },
            ],
            graphs: vec![],
        }];

        let pending_tasks = vec![
            GortexPendingTask {
                path: "C:\\repo\\track-done".to_string(),
                action: "tracking".to_string(),
                started_at_unix: 1000,
                message: None,
            },
            GortexPendingTask {
                path: "C:\\repo\\still-indexing".to_string(),
                action: "tracking".to_string(),
                started_at_unix: 1000,
                message: None,
            },
            GortexPendingTask {
                path: "C:\\repo\\empty-done".to_string(),
                action: "tracking".to_string(),
                started_at_unix: 1000,
                message: None,
            },
            GortexPendingTask {
                path: "C:\\repo\\ghost-timeout".to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
            GortexPendingTask {
                path: "C:\\repo\\being-untracked".to_string(),
                action: "untracking".to_string(),
                started_at_unix: 1000,
                message: None,
            },
        ];

        let suppressed = vec!["C:\\repo\\being-untracked".to_string()];
        let mut miss_counts = std::collections::HashMap::new();
        miss_counts.insert("c:\\repo\\ghost-timeout".to_string(), 3);

        // 当 daemon 正处于启动初始化（daemon_starting = true）时，禁止淘汰幽灵任务
        let starting_input = ManagedDbReconcileInput {
            tracked_projects: &tracked_projects,
            store_repos: &store_repos,
            store_available: true,
            daemon_projs: &daemon_projs,
            families: &families,
            config_paths: &[],
            pending_tasks: &pending_tasks,
            suppressed_paths: &suppressed,
            daemon_alive: true,
            daemon_starting: true,
            trigger_active: false,
            miss_counts: &miss_counts,
            miss_threshold: 3,
        };
        let starting_plan = evaluate_managed_db_reconciliation(&starting_input, dir_exists);
        assert!(starting_plan.expired_tracking.is_empty());

        let input = ManagedDbReconcileInput {
            tracked_projects: &tracked_projects,
            store_repos: &store_repos,
            store_available: true,
            daemon_projs: &daemon_projs,
            families: &families,
            config_paths: &[],
            pending_tasks: &pending_tasks,
            suppressed_paths: &suppressed,
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &miss_counts,
            miss_threshold: 3,
        };
        let plan = evaluate_managed_db_reconciliation(&input, dir_exists);

        assert_eq!(
            plan.completed_tracking,
            vec![
                "C:\\repo\\track-done".to_string(),
                "C:\\repo\\empty-done".to_string()
            ]
        );
        assert_eq!(
            plan.expired_tracking,
            vec!["C:\\repo\\ghost-timeout".to_string()]
        );
        assert_eq!(
            plan.newly_discovered_projects,
            vec!["C:\\repo\\external-ready".to_string()]
        );
    }

    #[test]
    fn test_pending_and_suppress_lifecycle_and_db_json_parsing() {
        use crate::tools::gortex::GortexService;
        use std::time::Duration;

        let store_json = r#"[
          {
            "name": "edit-rust",
            "path": "C:\\EXEXX\\edit-rust",
            "workspace": "default",
            "last_indexed": "2026-12-13T10:08:41+08:00",
            "stale": false,
            "indexed": true
          }
        ]"#;
        let store_parsed: Vec<GortexStoreRepoEntry> = serde_json::from_str(store_json).unwrap();
        assert_eq!(store_parsed.len(), 1);
        assert!(store_parsed[0].indexed);
        assert_eq!(store_parsed[0].path, "C:\\EXEXX\\edit-rust");

        let families_json = r#"{
          "families": [
            {
              "checkouts": [
                {
                  "root_path": "E:/111111/kwor/kwor",
                  "state": "checkout_ready",
                  "coordinator_live": false,
                  "removal": { "running": false }
                }
              ],
              "graphs": [
                { "state": "graph_ready", "served": true }
              ]
            }
          ]
        }"#;
        let families_parsed: GortexFamiliesResponse = serde_json::from_str(families_json).unwrap();
        assert_eq!(families_parsed.families.len(), 1);
        assert_eq!(
            families_parsed.families[0].checkouts[0].state,
            "checkout_ready"
        );
        assert!(!families_parsed.families[0].checkouts[0].removal.running);

        let test_path = "C:\\__gortex_unit_test_pending__\\repo";
        GortexService::clear_untrack_suppress(test_path);
        GortexService::remove_pending_task(test_path, None);

        GortexService::upsert_pending_task(test_path, "tracking", Some("indexing".to_string()));
        assert!(GortexService::is_path_pending_action(test_path, "tracking"));
        assert!(!GortexService::is_untrack_suppressed(test_path));

        GortexService::mark_untrack_suppressed(&[test_path.to_string()], Duration::from_secs(60));
        assert!(GortexService::is_untrack_suppressed(test_path));

        GortexService::clear_untrack_suppress(test_path);
        assert!(!GortexService::is_untrack_suppressed(test_path));

        GortexService::remove_pending_task(test_path, None);
        assert!(!GortexService::is_path_pending_action(test_path, "tracking"));
    }

    #[test]
    fn test_patrol_skips_disabled_and_unavailable_platforms_and_handles_shared_gemini_prompt() {
        use crate::tools::gortex::reconcile::{
            GlobalMcpPatrolTarget, GlobalPromptPatrolTarget,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_patrol_selective_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install_root = base.join("Gortex");
        let home_dir = base.join("home");
        std::fs::create_dir_all(&install_root).unwrap();
        std::fs::create_dir_all(home_dir.join(".codex")).unwrap();

        let exe_str = r"C:\Gortex\bin\gortex.exe";
        let codex_cfg = home_dir.join(".codex").join("config.toml");
        std::fs::write(&codex_cfg, "model = \"gpt-5-codex\"\n").unwrap();
        let cursor_cfg = home_dir.join(".cursor").join("mcp.json");
        let claude_cfg = home_dir.join(".claude.json");
        let antigravity_cfg = home_dir.join(".gemini").join("config").join("mcp_config.json");
        let gemini_cfg = home_dir.join(".gemini").join("settings.json");

        let codex_prompt = home_dir.join(".codex").join("AGENTS.md");
        let claude_prompt = home_dir.join(".claude").join("CLAUDE.md");
        let shared_gemini_prompt = home_dir.join(".gemini").join("GEMINI.md");

        let mut snapshots = McpPatrolSnapshots::default();

        // Codex enabled + available; Cursor enabled + NOT available; Antigravity enabled + available; Gemini & Claude disabled
        let global_mcps = vec![
            GlobalMcpPatrolTarget {
                agent: "codex".to_string(),
                config_path: codex_cfg.clone(),
                enabled: true,
                available: true,
            },
            GlobalMcpPatrolTarget {
                agent: "claude".to_string(),
                config_path: claude_cfg.clone(),
                enabled: false,
                available: true,
            },
            GlobalMcpPatrolTarget {
                agent: "cursor".to_string(),
                config_path: cursor_cfg.clone(),
                enabled: true,
                available: false,
            },
            GlobalMcpPatrolTarget {
                agent: "antigravity".to_string(),
                config_path: antigravity_cfg.clone(),
                enabled: true,
                available: true,
            },
            GlobalMcpPatrolTarget {
                agent: "gemini".to_string(),
                config_path: gemini_cfg.clone(),
                enabled: false,
                available: true,
            },
        ];
        let global_prompts = vec![
            GlobalPromptPatrolTarget {
                path: codex_prompt.clone(),
                active: true,
            },
            GlobalPromptPatrolTarget {
                path: claude_prompt.clone(),
                active: false,
            },
            GlobalPromptPatrolTarget {
                path: shared_gemini_prompt.clone(),
                active: true, // antigravity active keeps shared GEMINI.md alive
            },
        ];

        let outcome1 = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &[],
            &global_mcps,
            &global_prompts,
            &mut snapshots,
        );
        assert_eq!(outcome1.healed_global, 4); // codex mcp + antigravity mcp + codex prompt + gemini shared prompt
        assert!(codex_prompt.is_file());
        assert!(antigravity_cfg.is_file());
        assert!(shared_gemini_prompt.is_file());
        assert!(!cursor_cfg.exists(), "unavailable cursor must not be created");
        assert!(!claude_cfg.exists(), "disabled claude must be skipped");
        assert!(!claude_prompt.exists(), "disabled claude prompt must be skipped");
        assert!(!gemini_cfg.exists(), "disabled gemini must be skipped");

        // Later Cursor gets installed (available flips true while switch remained enabled) -> patrol auto-heals it!
        let mut global_mcps_after_install = global_mcps.clone();
        global_mcps_after_install[2].available = true;
        let outcome2 = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &[],
            &global_mcps_after_install,
            &global_prompts,
            &mut snapshots,
        );
        assert_eq!(outcome2.healed_global, 1);
        assert!(cursor_cfg.is_file(), "newly available enabled cursor must auto-heal");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_patrol_per_project_independence() {
        use crate::tools::gortex::project_mcp::{gortex_project_dir, gortex_project_mcp_config_path};
        use crate::tools::gortex::reconcile::{GlobalMcpPatrolTarget, ProjectMcpPatrolTarget};

        let base = std::env::temp_dir().join(format!(
            "gortex_patrol_proj_indep_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install_root = base.join("Gortex");
        let home_dir = base.join("home");
        let proj_a = base.join("proj_a");
        let proj_b = base.join("proj_b");
        std::fs::create_dir_all(&install_root).unwrap();
        std::fs::create_dir_all(&home_dir).unwrap();
        std::fs::create_dir_all(proj_a.join(".git").join("info")).unwrap();
        std::fs::create_dir_all(proj_b.join(".git").join("info")).unwrap();

        let exe_str = r"C:\Gortex\bin\gortex.exe";
        let proj_a_str = proj_a.to_string_lossy().to_string();
        let proj_b_str = proj_b.to_string_lossy().to_string();
        let codex_global_cfg = home_dir.join(".codex").join("config.toml");

        let mut snapshots = McpPatrolSnapshots::default();
        let global_mcps = vec![GlobalMcpPatrolTarget {
            agent: "codex".to_string(),
            config_path: codex_global_cfg.clone(),
            enabled: false,
            available: true,
        }];
        let project_targets = vec![
            ProjectMcpPatrolTarget {
                project_path: proj_a_str.clone(),
                enabled: true,
            },
            ProjectMcpPatrolTarget {
                project_path: proj_b_str.clone(),
                enabled: false,
            },
        ];

        let outcome = reconcile_mcp_patrol_at_paths(
            exe_str,
            &install_root,
            &project_targets,
            &global_mcps,
            &[],
            &mut snapshots,
        );
        assert!(outcome.healed_projects >= 8);
        assert_eq!(outcome.healed_global, 0);
        assert!(!codex_global_cfg.exists(), "global platforms must stay untouched");
        assert!(gortex_project_dir(&proj_a_str).is_dir());
        assert!(proj_a.join(".gortex.yaml").is_file());
        assert!(gortex_project_mcp_config_path("claude", &proj_a_str).unwrap().is_file());
        assert!(!gortex_project_dir(&proj_b_str).exists(), "disabled project B must not be provisioned");
        assert!(!proj_b.join(".gortex.yaml").exists());
        assert!(!gortex_project_mcp_config_path("claude", &proj_b_str).unwrap().exists());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_platform_detection_ignores_gortex_only_leftovers() {
        use crate::tools::gortex::integrations::{dir_has_platform_entries, gortex_agent_config_evidence};
        let base = std::env::temp_dir().join(format!(
            "gortex_detect_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let cursor_dir = base.join(".cursor");
        std::fs::create_dir_all(&cursor_dir).unwrap();
        std::fs::write(cursor_dir.join("mcp.json"), "{}").unwrap();
        assert!(!dir_has_platform_entries(&cursor_dir, &["mcp.json"]));
        std::fs::create_dir_all(cursor_dir.join("extensions")).unwrap();
        assert!(dir_has_platform_entries(&cursor_dir, &["mcp.json"]));
        let _ = gortex_agent_config_evidence("codex");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_prompt_doc_switches_filtering_cleanup_status_and_patrol() {
        use crate::tools::gortex::integrations::normalize_gortex_prompt_doc_name;
        use crate::tools::gortex::ownership::read_gortex_ownership;
        use crate::tools::gortex::project_mcp::{
            ensure_project_gortex_docs_mode_with_filter, gortex_project_dir,
            inspect_project_gortex_status_with_prompt_docs, remove_project_prompt_docs_by_names,
        };
        use crate::tools::gortex::reconcile::{
            reconcile_mcp_patrol_at_paths_with_prompt_docs, McpPatrolSnapshots,
            ProjectMcpPatrolTarget,
        };
        use std::collections::BTreeSet;

        assert_eq!(
            normalize_gortex_prompt_doc_name("READ.MD"),
            Some("read.md")
        );
        assert_eq!(normalize_gortex_prompt_doc_name("unknown.md"), None);

        let base = std::env::temp_dir().join(format!(
            "gortex_prompt_filter_test_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let install_root = base.join("Gortex");
        let proj = base.join("repo");
        std::fs::create_dir_all(&install_root).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        let proj_str = proj.to_string_lossy().to_string();
        let gortex_dir = gortex_project_dir(&proj_str);

        let mut enabled: BTreeSet<String> = BTreeSet::new();
        enabled.insert("search.md".to_string());
        enabled.insert("edit.md".to_string());

        let warns = ensure_project_gortex_docs_mode_with_filter(
            &proj_str,
            &install_root,
            true,
            Some(&enabled),
        );
        assert!(warns.is_empty(), "warns: {:?}", warns);
        assert!(gortex_dir.join("search.md").is_file());
        assert!(gortex_dir.join("edit.md").is_file());
        assert!(!gortex_dir.join("read.md").exists());
        assert!(!gortex_dir.join("使用gortex-mcp前必读内容.md").exists());

        let st = inspect_project_gortex_status_with_prompt_docs(
            &proj_str,
            Some(&install_root),
            None,
            Some(&enabled),
        );
        assert!(st.gortex_dir_exists);
        assert!(st.prompt_configured);
        assert!(st.prompt_complete);
        assert_eq!(st.prompt_file_count, 2);

        // Uncheck edit.md -> delete only edit.md & its ownership record
        enabled.remove("edit.md");
        let rm_warns = remove_project_prompt_docs_by_names(
            &proj_str,
            &install_root,
            &["edit.md".to_string()],
        );
        assert!(rm_warns.is_empty(), "rm_warns: {:?}", rm_warns);
        assert!(gortex_dir.join("search.md").is_file());
        assert!(!gortex_dir.join("edit.md").exists());

        let own = read_gortex_ownership(&install_root).unwrap();
        assert_eq!(own.project_prompts.len(), 1);
        assert!(own
            .project_prompts
            .values()
            .any(|v| v.path.ends_with("search.md")));

        // Leftover disabled doc triggers incomplete until patrol removes it
        std::fs::write(gortex_dir.join("read.md"), "stale").unwrap();
        let st_stale = inspect_project_gortex_status_with_prompt_docs(
            &proj_str,
            Some(&install_root),
            None,
            Some(&enabled),
        );
        assert!(!st_stale.prompt_complete);

        let mut snapshots = McpPatrolSnapshots::default();
        let proj_targets = vec![ProjectMcpPatrolTarget {
            project_path: proj_str.clone(),
            enabled: true,
        }];
        let exe_str = install_root
            .join("bin")
            .join("gortex.exe")
            .to_string_lossy()
            .to_string();
        let _ = reconcile_mcp_patrol_at_paths_with_prompt_docs(
            &exe_str,
            &install_root,
            &proj_targets,
            &[],
            &[],
            &mut snapshots,
            Some(&enabled),
        );
        assert!(gortex_dir.join("search.md").is_file());
        assert!(!gortex_dir.join("read.md").exists());
        assert!(!gortex_dir.join("edit.md").exists());

        let st_clean = inspect_project_gortex_status_with_prompt_docs(
            &proj_str,
            Some(&install_root),
            None,
            Some(&enabled),
        );
        assert!(st_clean.prompt_complete);
        assert_eq!(st_clean.prompt_file_count, 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_bridge_edit_schema_hardening_and_error_hints() {
        use crate::tools::gortex::bridge::{
            classify_outbound_mcp_rewrite, inject_tool_call_error_hint,
            rewrite_mcp_tools_list_response, HandshakeRewriteKind, ToolErrorTarget,
        };

        let edit_call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "edit", "arguments": {} }
        });
        assert_eq!(
            classify_outbound_mcp_rewrite(&edit_call),
            Some((
                "11".to_string(),
                HandshakeRewriteKind::ToolErrorHint(ToolErrorTarget::Edit)
            ))
        );
        let cap_call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "capabilities", "arguments": {} }
        });
        assert_eq!(classify_outbound_mcp_rewrite(&cap_call), None);

        // Hardens edit top-level description and field schemas in tools/list
        let resp_tools = r#"{
            "jsonrpc":"2.0",
            "id":2,
            "result":{
                "tools":[{
                    "name":"edit",
                    "description":"Apply guarded edits.",
                    "inputSchema":{
                        "type":"object",
                        "properties":{
                            "operation":{"type":"string"},
                            "target":{"type":"object"},
                            "match":{"type":"string"},
                            "replacement":{"type":"string"},
                            "content":{"type":"string"},
                            "changes":{"type":"array"},
                            "guard":{"type":"object"},
                            "options":{"type":"object"},
                            "dry_run":{"type":"boolean"},
                            "commit_evidence":{"type":"string"},
                            "output":{"type":"object"},
                            "view":{"type":"object"}
                        }
                    }
                },{
                    "name":"read",
                    "description":"Read file or symbol.",
                    "inputSchema":{
                        "type":"object",
                        "properties":{
                            "operation":{"type":"string"},
                            "target":{"type":"object"},
                            "view":{"type":"object"}
                        }
                    }
                }]
            }
        }"#;
        let rewritten = rewrite_mcp_tools_list_response(resp_tools).unwrap();
        let vt: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        let edit_tool = &vt["result"]["tools"][0];
        let edit_desc = edit_tool["description"].as_str().unwrap();
        assert!(edit_desc.contains(".gortex/edit.md"));
        assert!(edit_desc.contains("batch"));
        assert!(edit_desc.contains("old_string"));
        let props = &edit_tool["inputSchema"]["properties"];
        assert!(props.get("view").is_none());
        assert!(props["target"]["description"]
            .as_str()
            .unwrap()
            .contains("batch"));
        assert!(props["match"]["description"]
            .as_str()
            .unwrap()
            .contains("old_string"));
        assert!(props["guard"]["description"]
            .as_str()
            .unwrap()
            .contains("expected_occurrences"));
        assert!(props["options"]["description"]
            .as_str()
            .unwrap()
            .contains("repo"));
        assert!(props["options"]["description"]
            .as_str()
            .unwrap()
            .contains("physical_evidence/digest"));
        assert!(props["dry_run"]["description"]
            .as_str()
            .unwrap()
            .contains("old_string"));
        assert!(props["commit_evidence"]["description"]
            .as_str()
            .unwrap()
            .contains("batch"));
        assert!(props["output"]["description"]
            .as_str()
            .unwrap()
            .contains("file/symbol/write"));
        let read_tool = &vt["result"]["tools"][1];
        let read_desc = read_tool["description"].as_str().unwrap();
        assert!(read_desc.contains("symbols"));
        assert!(read_desc.contains("max_bytes"));
        assert!(read_tool["inputSchema"]["properties"]["target"]["description"]
            .as_str()
            .unwrap()
            .contains("artifact"));

        // Non-error tool result passes through untouched
        let ok_resp = r#"{"jsonrpc":"2.0","id":11,"result":{"content":[{"type":"text","text":"applied"}]}}"#;
        assert!(inject_tool_call_error_hint(ok_resp, ToolErrorTarget::Edit).is_none());

        // Parameter validation error gets 4-op schema cheat sheet & is idempotent
        let param_err = r#"{"jsonrpc":"2.0","id":11,"result":{"isError":true,"content":[{"type":"text","text":"invalid_argument: unexpected old_string"}]}}"#;
        let hinted_param = inject_tool_call_error_hint(param_err, ToolErrorTarget::Edit).unwrap();
        let vp: serde_json::Value = serde_json::from_str(&hinted_param).unwrap();
        let param_txt = vp["result"]["content"][0]["text"].as_str().unwrap();
        assert!(param_txt.contains(if test_prompt_is_chinese() {
            "[Gortex 纠偏]"
        } else {
            "[Gortex correction]"
        }));
        assert!(param_txt.contains("old_string"));
        assert!(param_txt.contains(".gortex/edit.md"));
        assert!(inject_tool_call_error_hint(&hinted_param, ToolErrorTarget::Edit).is_none());

        // Match anchor failure gets read-first & <repo>/ guidance
        let match_err = r#"{"jsonrpc":"2.0","id":11,"result":{"isError":true,"content":[{"type":"text","text":"match string not found in file"}]}}"#;
        let hinted_match = inject_tool_call_error_hint(match_err, ToolErrorTarget::Edit).unwrap();
        let vm: serde_json::Value = serde_json::from_str(&hinted_match).unwrap();
        let hinted_match_text = vm["result"]["content"][0]["text"].as_str().unwrap();
        assert!(hinted_match_text.contains("read(operation:\"file\""));

        // Mode lock failure gets planning_mode unlock command
        let mode_err = r#"{"jsonrpc":"2.0","id":11,"result":{"isError":true,"content":[{"type":"text","text":"tool_blocked_by_mode"}]}}"#;
        let hinted_mode = inject_tool_call_error_hint(mode_err, ToolErrorTarget::Edit).unwrap();
        assert!(hinted_mode.contains("planning_mode"));

        // JSON-RPC protocol error object also gets hint
        let rpc_err = r#"{"jsonrpc":"2.0","id":11,"error":{"code":-32602,"message":"Invalid params"}}"#;
        let hinted_rpc = inject_tool_call_error_hint(rpc_err, ToolErrorTarget::Edit).unwrap();
        let vr: serde_json::Value = serde_json::from_str(&hinted_rpc).unwrap();
        assert!(vr["error"]["message"]
            .as_str()
            .unwrap()
            .contains(if test_prompt_is_chinese() {
                "[Gortex 纠偏]"
            } else {
                "[Gortex correction]"
            }));

        // base_sha drift must route to base_sha drift hint, not substring-matched "match" anchor hint
        let drift_err = r#"{"jsonrpc":"2.0","id":11,"result":{"isError":true,"content":[{"type":"text","text":"base_sha mismatch — re-read and resubmit"}]}}"#;
        let hinted_drift = inject_tool_call_error_hint(drift_err, ToolErrorTarget::Edit).unwrap();
        assert!(hinted_drift.contains("base_sha"));
        assert!(!hinted_drift.contains("唯一锚点取 3~8 行"));
        assert!(!hinted_drift.contains("3~8-line anchor"));

        // Uncertain write / timeout must direct caller to receipt / status_only instead of blind replay
        let timeout_err = r#"{"jsonrpc":"2.0","id":11,"result":{"isError":true,"content":[{"type":"text","text":"mutation_commit=commit-1 the work may still complete in the background"}]}}"#;
        let hinted_timeout =
            inject_tool_call_error_hint(timeout_err, ToolErrorTarget::Edit).unwrap();
        assert!(hinted_timeout.contains("change(operation:\\\"receipt\\\")"));

        // Pending symbol edit on refactor gets require_fresh + freshness_scope hint
        let pending_err = r#"{"jsonrpc":"2.0","id":12,"result":{"isError":true,"content":[{"type":"text","text":"symbol_edit_pending: wait for background publication"}]}}"#;
        let hinted_pending =
            inject_tool_call_error_hint(pending_err, ToolErrorTarget::Refactor).unwrap();
        assert!(hinted_pending.contains("require_fresh"));
        assert!(hinted_pending.contains("freshness_scope"));

        // Projection deadline on search gets text/files fallback hint
        let proj_err = r#"{"jsonrpc":"2.0","id":13,"result":{"isError":true,"content":[{"type":"text","text":"projection: build past the deadline"}]}}"#;
        let hinted_proj = inject_tool_call_error_hint(proj_err, ToolErrorTarget::Search).unwrap();
        assert!(hinted_proj.contains("search(operation:\\\"text\\\")"));
    }

    #[test]
    fn test_bridge_verbatim_templates_and_all_11_error_targets() {
        use crate::tools::gortex::bridge::{
            classify_outbound_mcp_rewrite, get_benchmark_templates_for_tool,
            inject_tool_call_error_hint, HandshakeRewriteKind, ToolErrorTarget,
        };

        for (tool, expected_target) in [
            ("edit", ToolErrorTarget::Edit),
            ("refactor", ToolErrorTarget::Refactor),
            ("read", ToolErrorTarget::Read),
            ("search", ToolErrorTarget::Search),
            ("analyze", ToolErrorTarget::Analyze),
            ("relations", ToolErrorTarget::Relations),
            ("trace", ToolErrorTarget::Trace),
            ("change", ToolErrorTarget::Change),
            ("workspace", ToolErrorTarget::Workspace),
            ("workspace_admin", ToolErrorTarget::WorkspaceAdmin),
            ("session", ToolErrorTarget::Session),
        ] {
            let tmpl = get_benchmark_templates_for_tool(tool)
                .unwrap_or_else(|| panic!("missing benchmark template for {}", tool));
            assert!(
                (tmpl.contains("完整基准调用模板") || tmpl.contains("Complete baseline templates"))
                    && tmpl.contains(tool),
                "unexpected template header for {}: {}",
                tool,
                tmpl
            );
            let call = serde_json::json!({
                "jsonrpc": "2.0",
                "id": 99,
                "method": "tools/call",
                "params": { "name": tool, "arguments": {} }
            });
            assert_eq!(
                classify_outbound_mcp_rewrite(&call),
                Some(("99".to_string(), HandshakeRewriteKind::ToolErrorHint(expected_target)))
            );
        }

        // read error returns full verbatim read templates (all 7 ops) without mixing other tools
        let read_err = r#"{"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":"invalid_argument: unexpected options.repo"}]}}"#;
        let hinted_read = inject_tool_call_error_hint(read_err, ToolErrorTarget::Read).unwrap();
        let vr: serde_json::Value = serde_json::from_str(&hinted_read).unwrap();
        let read_txt = vr["result"]["content"][0]["text"].as_str().unwrap();
        assert!(read_txt.contains("operation"));
        assert!(read_txt.contains("artifact"));
        assert!(!read_txt.contains("handle_save_user"));
        assert!(!read_txt.contains("old_call()"));

        // trace & change accepted_by false-positive redline + full templates
        let trace_err = r#"{"jsonrpc":"2.0","id":2,"result":{"isError":true,"content":[{"type":"text","text":"unsupported_target: accepted_by flow/path/taint"}]}}"#;
        let hinted_trace = inject_tool_call_error_hint(trace_err, ToolErrorTarget::Trace).unwrap();
        assert!(hinted_trace.contains("trace"));
        assert!(hinted_trace.contains(".gortex/trace.md"));

        let change_err = r#"{"jsonrpc":"2.0","id":3,"result":{"isError":true,"content":[{"type":"text","text":"unsupported_target: accepted_by tests"}]}}"#;
        let hinted_change =
            inject_tool_call_error_hint(change_err, ToolErrorTarget::Change).unwrap();
        assert!(hinted_change.contains("change"));
        assert!(hinted_change.contains(".gortex/change.md"));
        assert!(hinted_change.contains("impact"));

        // no_lsp_for & file_not_indexed concise circuit breakers
        let lsp_err = r#"{"jsonrpc":"2.0","id":4,"result":{"isError":true,"content":[{"type":"text","text":"no_lsp_for: rust"}]}}"#;
        let hinted_lsp = inject_tool_call_error_hint(lsp_err, ToolErrorTarget::Change).unwrap();
        assert!(hinted_lsp.contains(if test_prompt_is_chinese() {
            "立即熔断改走原生编译检查"
        } else {
            "native compilation checks"
        }));

        let unindexed_err = r#"{"jsonrpc":"2.0","id":5,"result":{"isError":true,"content":[{"type":"text","text":"file_not_indexed"}]}}"#;
        let hinted_unindexed =
            inject_tool_call_error_hint(unindexed_err, ToolErrorTarget::Read).unwrap();
        assert!(hinted_unindexed.contains("read(operation:\\\"file\\\""));

        // relations, workspace, workspace_admin, session all inject their verbatim templates
        for target in [
            ToolErrorTarget::Relations,
            ToolErrorTarget::Workspace,
            ToolErrorTarget::WorkspaceAdmin,
            ToolErrorTarget::Session,
        ] {
            let expected_snippet = match (test_prompt_is_chinese(), target) {
                (true, ToolErrorTarget::Relations) => "查导入路径",
                (true, ToolErrorTarget::Workspace) => "查仓库清单",
                (true, ToolErrorTarget::WorkspaceAdmin) => "全量重索引",
                (true, ToolErrorTarget::Session) => "切换规划/编辑模式",
                (false, ToolErrorTarget::Relations) => "relations",
                (false, ToolErrorTarget::Workspace) => "workspace",
                (false, ToolErrorTarget::WorkspaceAdmin) => "workspace_admin",
                (false, ToolErrorTarget::Session) => "session",
                _ => unreachable!(),
            };
            let err = r#"{"jsonrpc":"2.0","id":6,"result":{"isError":true,"content":[{"type":"text","text":"invalid_argument"}]}}"#;
            let hinted = inject_tool_call_error_hint(err, target).unwrap();
            assert!(
                hinted.contains(expected_snippet),
                "missing snippet {:?} in {:?}",
                expected_snippet,
                hinted
            );
        }
    }

    #[test]
    fn test_bridge_ui_prompt_doc_switch_binding() {
        use std::collections::BTreeSet;
        use crate::tools::gortex::bridge::{
            build_mcp_initialize_instructions, classify_outbound_mcp_rewrite_with_docs,
            inject_tool_call_error_hint_with_docs, rewrite_mcp_tools_list_response_with_docs,
            HandshakeRewriteKind, ToolErrorTarget,
        };
        use crate::tools::gortex::integrations::GORTEX_DEFAULT_PROMPT_FILES;

        let mut enabled_8: BTreeSet<String> = GORTEX_DEFAULT_PROMPT_FILES
            .iter()
            .map(|&s| s.to_string())
            .collect();
        enabled_8.remove("refactor.md");
        enabled_8.remove("其他.md");

        // Disabled docs must NOT be intercepted for error hints
        let refactor_call = serde_json::json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "name": "refactor", "arguments": {} }
        });
        assert_eq!(
            classify_outbound_mcp_rewrite_with_docs(&refactor_call, Some(&enabled_8)),
            None
        );
        let session_call = serde_json::json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": { "name": "session", "arguments": {} }
        });
        assert_eq!(
            classify_outbound_mcp_rewrite_with_docs(&session_call, Some(&enabled_8)),
            None
        );

        let err = r#"{"jsonrpc":"2.0","id":10,"result":{"isError":true,"content":[{"type":"text","text":"invalid_argument"}]}}"#;
        assert!(inject_tool_call_error_hint_with_docs(
            err,
            ToolErrorTarget::Refactor,
            Some(&enabled_8)
        )
        .is_none());
        assert!(inject_tool_call_error_hint_with_docs(
            err,
            ToolErrorTarget::Session,
            Some(&enabled_8)
        )
        .is_none());
        assert!(inject_tool_call_error_hint_with_docs(
            err,
            ToolErrorTarget::Relations,
            Some(&enabled_8)
        )
        .is_some());

        // Initialize instructions & tools/list drop disabled .md references
        let inst_8 = build_mcp_initialize_instructions(Some(&enabled_8));
        assert!(inst_8.contains(&format!(".gortex/{}", test_prompt_doc_name("required"))));
        assert!(inst_8.contains("UTF-8"));
        assert!(!inst_8.contains("refactor"));
        assert!(inst_8.contains("relations"));

        let empty_set: BTreeSet<String> = BTreeSet::new();
        let inst_0 = build_mcp_initialize_instructions(Some(&empty_set));
        assert!(inst_0.contains("UTF-8"));
        assert!(!inst_0.contains(".gortex/"));

        let resp_tools = r#"{
            "jsonrpc":"2.0",
            "id":2,
            "result":{
                "tools":[
                    {"name":"explore","description":"explore","inputSchema":{"type":"object","properties":{}}},
                    {"name":"refactor","description":"refactor","inputSchema":{"type":"object","properties":{"view":{"type":"object"}}}},
                    {"name":"session","description":"session","inputSchema":{"type":"object","properties":{}}},
                    {"name":"relations","description":"relations","inputSchema":{"type":"object","properties":{}}}
                ]
            }
        }"#;
        let rewritten =
            rewrite_mcp_tools_list_response_with_docs(resp_tools, Some(&enabled_8)).unwrap();
        let vt: serde_json::Value = serde_json::from_str(&rewritten).unwrap();
        let tools_arr = vt["result"]["tools"].as_array().unwrap();
        assert!(tools_arr.iter().all(|t| t["name"] != "explore"));
        let refactor_desc = tools_arr
            .iter()
            .find(|t| t["name"] == "refactor")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(!refactor_desc.contains(".gortex/refactor.md"));
        assert!(!refactor_desc.contains(".gortex/"));
        assert!(refactor_desc.contains("help"));
        if test_prompt_is_chinese() {
            assert!(refactor_desc.contains("避免与原生工具混用"));
        } else {
            assert!(refactor_desc.contains("avoid mixing with native tools"));
            assert!(refactor_desc.contains("explicit user confirmation in advance"));
        }
        let session_desc = tools_arr
            .iter()
            .find(|t| t["name"] == "session")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(!session_desc.contains(&format!(".gortex/{}", test_prompt_doc_name("other"))));
        assert!(session_desc.contains(&format!(".gortex/{}", test_prompt_doc_name("required"))));
        let relations_desc = tools_arr
            .iter()
            .find(|t| t["name"] == "relations")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        assert!(relations_desc.contains(".gortex/relations.md"));
        assert!(relations_desc.contains("help"));
        if test_prompt_is_chinese() {
            assert!(relations_desc.contains("避免与原生工具混用"));
        } else {
            assert!(relations_desc.contains("avoid mixing with native tools"));
            assert!(relations_desc.contains("explicit user confirmation in advance"));
        }

        // Verify enabled relations call still classifies when 8/10 active
        let rel_call = serde_json::json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": { "name": "relations", "arguments": {} }
        });
        assert_eq!(
            classify_outbound_mcp_rewrite_with_docs(&rel_call, Some(&enabled_8)),
            Some(("12".to_string(), HandshakeRewriteKind::ToolErrorHint(ToolErrorTarget::Relations)))
        );
    }

    #[test]
    fn test_dynamic_prompt_rendering_and_head_tail_check() {
        use std::collections::BTreeSet;
        use crate::tools::gortex::integrations::{
            gortex_builtin_prompt_body, gortex_builtin_prompt_body_for_docs,
            gortex_embedded_prompt_docs, gortex_prompt_block, prompt_block_matches_head_tail,
            render_gortex_prompt_doc_bytes, GORTEX_DEFAULT_PROMPT_FILES,
        };

        let docs = gortex_embedded_prompt_docs();
        let required_name = test_prompt_doc_name("required");
        let required_raw = docs
            .iter()
            .find(|(name, _)| name == required_name)
            .map(|(_, b)| b.clone())
            .unwrap();

        let all_set: BTreeSet<String> = GORTEX_DEFAULT_PROMPT_FILES
            .iter()
            .map(|&s| s.to_string())
            .collect();
        assert_eq!(
            render_gortex_prompt_doc_bytes(required_name, &required_raw, Some(&all_set)),
            required_raw
        );

        let mut enabled_8 = all_set.clone();
        enabled_8.remove("refactor.md");
        enabled_8.remove("其他.md");
        let rendered_8 = String::from_utf8(render_gortex_prompt_doc_bytes(
            required_name,
            &required_raw,
            Some(&enabled_8),
        ))
        .unwrap();
        assert!(!rendered_8.contains(".gortex/refactor.md"));
        assert!(!rendered_8.contains(".gortex/其他.md"));
        assert!(rendered_8.contains(".gortex/search.md"));
        assert!(rendered_8.contains(".gortex/relations.md"));

        let mut no_required = BTreeSet::new();
        no_required.insert("search.md".to_string());
        no_required.insert("read.md".to_string());
        let body_no_req = gortex_builtin_prompt_body_for_docs(Some(&no_required));
        assert!(!body_no_req.contains(&format!(".gortex/{}", required_name)));
        assert!(body_no_req.contains(".gortex/search.md"));
        assert!(body_no_req.contains(".gortex/read.md"));
        assert!(body_no_req.contains("UTF-8"));

        let empty_set: BTreeSet<String> = BTreeSet::new();
        let body_empty = gortex_builtin_prompt_body_for_docs(Some(&empty_set));
        assert!(!body_empty.contains(".gortex/"));
        assert!(body_empty.contains("UTF-8"));

        // Head/tail 10-char boundary check does not fail on interior body drift
        let expected_block = gortex_prompt_block(gortex_builtin_prompt_body());
        let shifted_block = gortex_prompt_block(&body_no_req);
        assert!(prompt_block_matches_head_tail(&shifted_block, &expected_block));
        assert!(!prompt_block_matches_head_tail("tampered text", &expected_block));
    }

    #[test]
    fn test_omp_global_limits_skips_when_config_missing() {
        use crate::tools::gortex::integrations::ensure_omp_global_limits_at_path;

        let base = std::env::temp_dir().join(format!(
            "gortex_omp_missing_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let missing_cfg = base.join(".omp").join("agent").join("config.yml");

        let changed =
            ensure_omp_global_limits_at_path(&missing_cfg).expect("missing skips cleanly");
        assert!(!changed);
        assert!(!missing_cfg.exists());
        assert!(!base.join(".omp").exists());
    }

    #[test]
    fn test_omp_global_limits_inserts_tools_section_and_is_idempotent() {
        use crate::tools::gortex::integrations::{
            ensure_omp_global_limits_at_path, OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB,
            OMP_GLOBAL_OUTPUT_MAX_COLUMNS,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_omp_insert_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.yml");

        let initial = concat!(
            "# OMP user config\n",
            "symbolPreset: unicode\n",
            "theme:\n",
            "  dark: titanium\n",
            "memory:\n",
            "  backend: mnemopi\n"
        );
        std::fs::write(&cfg, initial).unwrap();

        let changed = ensure_omp_global_limits_at_path(&cfg).expect("insert omp limits");
        assert!(changed);

        let updated = std::fs::read_to_string(&cfg).unwrap();
        assert!(updated.contains("# OMP user config"));
        let parsed: serde_yaml::Value =
            serde_yaml::from_str(&updated).expect("valid YAML after insert");
        assert_eq!(
            parsed["tools"]["outputMaxColumns"].as_u64(),
            Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS)
        );
        assert_eq!(
            parsed["tools"]["artifactSpillThreshold"].as_u64(),
            Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
        );
        assert_eq!(parsed["memory"]["backend"].as_str(), Some("mnemopi"));

        let changed_again = ensure_omp_global_limits_at_path(&cfg).expect("idempotent");
        assert!(!changed_again);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_omp_global_limits_preserves_zero_and_corrects_other_values() {
        use crate::tools::gortex::integrations::{
            ensure_omp_global_limits_at_path, OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB,
            OMP_GLOBAL_OUTPUT_MAX_COLUMNS,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_omp_zero_and_fix_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.yml");

        // 1. outputMaxColumns = 0 must be preserved while fixing artifactSpillThreshold = 50 -> 220
        std::fs::write(
            &cfg,
            "tools:\n  outputMaxColumns: 0\n  artifactSpillThreshold: 50\n  readLineNumbers: true\n",
        )
        .unwrap();
        assert!(ensure_omp_global_limits_at_path(&cfg).unwrap());
        let parsed: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(parsed["tools"]["outputMaxColumns"].as_u64(), Some(0));
        assert_eq!(
            parsed["tools"]["artifactSpillThreshold"].as_u64(),
            Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
        );
        assert_eq!(parsed["tools"]["readLineNumbers"].as_bool(), Some(true));
        // Next run is a no-op with 0 still preserved.
        assert!(!ensure_omp_global_limits_at_path(&cfg).unwrap());

        // 2. Non-zero / non-225280 values (768, 32768, quoted "0", negative -1) -> corrected to 225280
        for bad_col in ["768", "32768", "\"0\"", "-1"] {
            std::fs::write(
                &cfg,
                format!("tools:\n  outputMaxColumns: {}\n  artifactSpillThreshold: 220\n", bad_col),
            )
            .unwrap();
            assert!(
                ensure_omp_global_limits_at_path(&cfg).unwrap(),
                "bad outputMaxColumns={bad_col} should be corrected"
            );
            let p: serde_yaml::Value =
                serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
            assert_eq!(
                p["tools"]["outputMaxColumns"].as_u64(),
                Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS),
                "bad_col={bad_col} must normalize to 225280"
            );
            assert_eq!(
                p["tools"]["artifactSpillThreshold"].as_u64(),
                Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
            );
        }

        // 3. String "100kb" / 102400 -> corrected to integer 220
        for bad_spill in ["\"100kb\"", "102400", "200"] {
            std::fs::write(
                &cfg,
                format!("tools:\n  outputMaxColumns: 225280\n  artifactSpillThreshold: {}\n", bad_spill),
            )
            .unwrap();
            assert!(
                ensure_omp_global_limits_at_path(&cfg).unwrap(),
                "bad artifactSpillThreshold={bad_spill} should be corrected"
            );
            let p: serde_yaml::Value =
                serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
            assert_eq!(
                p["tools"]["artifactSpillThreshold"].as_u64(),
                Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
            );
        }

        // 4. Flow-style `tools: { ... }` is cleanly upgraded while keeping sibling options
        std::fs::write(
            &cfg,
            "symbolPreset: unicode\ntools: { readLineNumbers: true, outputMaxColumns: 768 }\n",
        )
        .unwrap();
        assert!(ensure_omp_global_limits_at_path(&cfg).unwrap());
        let p: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(p["symbolPreset"].as_str(), Some("unicode"));
        assert_eq!(p["tools"]["readLineNumbers"].as_bool(), Some(true));
        assert_eq!(
            p["tools"]["outputMaxColumns"].as_u64(),
            Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS)
        );
        assert_eq!(
            p["tools"]["artifactSpillThreshold"].as_u64(),
            Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_omp_global_limits_preserves_bom_crlf_comments_and_nested_keys() {
        use crate::tools::gortex::integrations::{
            ensure_omp_global_limits_at_path, OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB,
            OMP_GLOBAL_OUTPUT_MAX_COLUMNS,
        };

        let base = std::env::temp_dir().join(format!(
            "gortex_omp_bom_crlf_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.yml");

        let initial = concat!(
            "\u{feff}# Top header comment\r\n",
            "tools:\r\n",
            "  outputMaxColumns: 768 # keep this comment\r\n",
            "  webSearch:\r\n",
            "    maxResults: 5\r\n",
            "\r\n",
            "memory:\r\n",
            "  backend: mnemopi\r\n"
        );
        std::fs::write(&cfg, initial).unwrap();

        assert!(ensure_omp_global_limits_at_path(&cfg).unwrap());
        let updated = std::fs::read_to_string(&cfg).unwrap();
        assert!(updated.starts_with('\u{feff}'), "BOM should be preserved");
        assert!(
            updated.contains("\r\n") && !updated.replace("\r\n", "").contains('\n'),
            "CRLF line endings should be preserved"
        );
        assert!(updated.contains("# Top header comment"));
        assert!(updated.contains("# keep this comment"));

        let parsed: serde_yaml::Value =
            serde_yaml::from_str(updated.trim_start_matches('\u{feff}')).unwrap();
        assert_eq!(
            parsed["tools"]["outputMaxColumns"].as_u64(),
            Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS)
        );
        assert_eq!(
            parsed["tools"]["artifactSpillThreshold"].as_u64(),
            Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
        );
        assert_eq!(parsed["tools"]["webSearch"]["maxResults"].as_u64(), Some(5));
        assert_eq!(parsed["memory"]["backend"].as_str(), Some("mnemopi"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_reconcile_omp_global_limits_monitors_and_restores_with_snapshot() {
        use crate::tools::gortex::integrations::{
            OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB, OMP_GLOBAL_OUTPUT_MAX_COLUMNS,
        };
        use std::sync::Mutex;
        use std::time::SystemTime;

        let base = std::env::temp_dir().join(format!(
            "gortex_omp_reconcile_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let cfg = base.join("config.yml");
        let snapshot: Mutex<Option<(SystemTime, u64)>> = Mutex::new(None);

        // 1. Missing file -> skips cleanly, snapshot stays None
        assert!(!reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(snapshot.lock().unwrap().is_none());
        assert!(!cfg.exists());

        // 2. File appears without limits -> populated (225280, 220) and snapshot cached
        std::fs::write(&cfg, "symbolPreset: unicode\n").unwrap();
        assert!(reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(snapshot.lock().unwrap().is_some());

        // 3. Unchanged -> short-circuits cleanly
        assert!(!reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());

        // 4. External modification changes outputMaxColumns to 0 (valid) with artifactSpillThreshold=220 -> keeps 0
        std::fs::write(
            &cfg,
            "symbolPreset: unicode\ntools:\n  outputMaxColumns: 0\n  artifactSpillThreshold: 220\n",
        )
        .unwrap();
        assert!(!reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());
        let kept_zero: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(kept_zero["tools"]["outputMaxColumns"].as_u64(), Some(0));

        // 5. External modification sets disallowed value -> auto-restored to 225280 & 220
        std::fs::write(
            &cfg,
            "symbolPreset: unicode\ntools:\n  outputMaxColumns: 768\n  artifactSpillThreshold: 50\n",
        )
        .unwrap();
        assert!(reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());
        let restored: serde_yaml::Value =
            serde_yaml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(
            restored["tools"]["outputMaxColumns"].as_u64(),
            Some(OMP_GLOBAL_OUTPUT_MAX_COLUMNS)
        );
        assert_eq!(
            restored["tools"]["artifactSpillThreshold"].as_u64(),
            Some(OMP_GLOBAL_ARTIFACT_SPILL_THRESHOLD_KB)
        );

        // 6. External deletion -> does not recreate, clears snapshot
        std::fs::remove_file(&cfg).unwrap();
        assert!(!reconcile_omp_global_limits_at_path(&cfg, &snapshot).unwrap());
        assert!(!cfg.exists());
        assert!(snapshot.lock().unwrap().is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn test_long_running_pending_tracking_not_evicted_by_age() {
        let test_path = "C:\\__gortex_unit_test_long_track__\\repo";
        GortexService::remove_pending_task(test_path, None);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        // 模拟超大项目持续建图超过 2 小时（远超旧逻辑 1200s 上限）
        let old_started_at = now.saturating_sub(7200);
        GortexService::upsert_pending_task_with_timestamp_for_test(
            test_path,
            "tracking",
            old_started_at,
            Some("long running track".to_string()),
        );

        let tasks = GortexService::get_pending_tasks();
        assert!(
            tasks
                .iter()
                .any(|t| t.action == "tracking" && t.path == test_path),
            "pending tracking task should never be evicted solely by elapsed time"
        );

        let empty_misses = std::collections::HashMap::new();
        let mut reached_misses = std::collections::HashMap::new();
        reached_misses.insert(test_path.to_ascii_lowercase(), 3);

        // 只要仍在 config / daemon / store 中可见，无论经过多久都不应被淘汰
        let config_paths = vec![test_path.to_string()];
        let seen_input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: true,
            daemon_projs: &[],
            families: &[],
            config_paths: &config_paths,
            pending_tasks: &tasks,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &reached_misses,
            miss_threshold: 3,
        };
        let seen_plan = evaluate_managed_db_reconciliation(&seen_input, |_| true);
        assert!(seen_plan.expired_tracking.is_empty());

        // 若三处均未出现但触发器仍在执行或未达连续漏检阈值，也不得仅按时间淘汰
        let warming_input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: true,
            daemon_projs: &[],
            families: &[],
            config_paths: &[],
            pending_tasks: &tasks,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: true,
            miss_counts: &reached_misses,
            miss_threshold: 3,
        };
        assert!(evaluate_managed_db_reconciliation(&warming_input, |_| true).expired_tracking.is_empty());

        let below_thresh_input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: true,
            daemon_projs: &[],
            families: &[],
            config_paths: &[],
            pending_tasks: &tasks,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &empty_misses,
            miss_threshold: 3,
        };
        assert!(evaluate_managed_db_reconciliation(&below_thresh_input, |_| true).expired_tracking.is_empty());

        // 仅当 daemon 就绪、未在启动/触发中、store 可读且连续漏检达到阈值时才按幽灵任务清理
        let ghost_input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: true,
            daemon_projs: &[],
            families: &[],
            config_paths: &[],
            pending_tasks: &tasks,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &reached_misses,
            miss_threshold: 3,
        };
        let ghost_plan = evaluate_managed_db_reconciliation(&ghost_input, |_| true);
        assert_eq!(ghost_plan.expired_tracking, vec![test_path.to_string()]);

        GortexService::remove_pending_task(test_path, None);
    }

    #[test]
    fn test_daemon_detailed_status_prioritizes_state_file_and_filters_cli_pids() {
        use crate::tools::gortex::service::{
            filter_non_cli_gortex_pids, GortexService,
        };
        use crate::tools::gortex::types::GortexRuntimeState;
        use std::collections::HashSet;

        // 1. 提前写出了 daemon.pid，但 daemon.state.json 仍在 opening_store，必须优先判为 starting 而非 ready
        let opening_state = GortexRuntimeState {
            pid: Some(12572),
            startup_phase: Some("opening_store".to_string()),
            ..Default::default()
        };
        let res = GortexService::classify_daemon_detailed_status_with_probe(
            Some(&opening_state),
            Some(12572),
            false,
            &[12572, 22334],
            |pid| pid == 12572,
        );
        assert_eq!(res, (false, true, Some(12572), Some("opening_store".to_string())));

        // 2. 启动宽限期 + state.json 尚未落盘，非 CLI 进程存活时应保持 starting
        let grace_res = GortexService::classify_daemon_detailed_status_with_probe(
            None,
            None,
            true,
            &[9001],
            |pid| pid == 9001,
        );
        assert_eq!(grace_res, (false, true, Some(9001), Some("starting".to_string())));

        // 3. 上报 failed / startup_error 时不得误报为 serving，应进入 unresponsive
        let failed_state = GortexRuntimeState {
            pid: Some(12572),
            startup_phase: Some("failed".to_string()),
            startup_error: Some("migration aborted".to_string()),
            ..Default::default()
        };
        let failed_res = GortexService::classify_daemon_detailed_status_with_probe(
            Some(&failed_state),
            Some(12572),
            false,
            &[12572],
            |pid| pid == 12572,
        );
        assert_eq!(failed_res, (false, false, Some(12572), Some("unresponsive".to_string())));

        // 4. 过滤活动 CLI 子进程及缓存中已退出的死 PID，防止“2 个残留进程”误报
        let mut active_cli = HashSet::new();
        active_cli.insert(3002);
        let filtered = filter_non_cli_gortex_pids(
            vec![12572, 3002, 3003],
            &active_cli,
            |pid| pid == 12572 || pid == 3002, // 3003 已退出
        );
        assert_eq!(filtered, vec![12572]);
    }

    #[test]
    fn test_indexing_guards_for_track_register_and_untrack() {
        let indexing_ext = GortexProjectInfo {
            path: r"E:\aex\Documents\sub2api-0.2.29\sub2api-0.2.29".to_string(),
            name: "sub2api-0.2.29".to_string(),
            status: "indexing".to_string(),
            tracked: true,
            is_external: true,
            ..Default::default()
        };
        let ready_proj = GortexProjectInfo {
            path: r"C:\EXEXX\edit-rust".to_string(),
            name: "edit-rust".to_string(),
            status: "ready".to_string(),
            tracked: true,
            ..Default::default()
        };
        let stopped_proj = GortexProjectInfo {
            path: r"D:\repo\stopped".to_string(),
            name: "stopped".to_string(),
            status: "stopped".to_string(),
            tracked: true,
            ..Default::default()
        };

        // 外部接入建图中项目也必须阻塞新的 track，并阻塞其自身的注册/untrack，但允许其他 ready 项目操作
        let details = vec![indexing_ext.clone(), ready_proj.clone(), stopped_proj.clone()];
        assert_eq!(
            GortexService::find_blocking_indexing_project_in(&details, &[]),
            Some(indexing_ext.path.clone())
        );
        assert!(GortexService::is_target_indexing_in(
            &indexing_ext.path,
            &details,
            &[]
        ));
        assert!(!GortexService::is_target_indexing_in(
            &ready_proj.path,
            &details,
            &[]
        ));

        // 全部为终态 / 停机态时，即使 pending_tasks 中残留 stopped 项也不误锁
        let pending_for_stopped = vec![GortexPendingTask {
            path: stopped_proj.path.clone(),
            action: "tracking".to_string(),
            started_at_unix: 100,
            message: None,
        }];
        let terminal_details = vec![ready_proj.clone(), stopped_proj.clone()];
        assert_eq!(
            GortexService::find_blocking_indexing_project_in(
                &terminal_details,
                &pending_for_stopped
            ),
            None
        );

        // 刚提交进 pending_tasks 且尚未出现在列表中的项目必须立即阻塞后续 track/register/untrack
        let new_pending = vec![GortexPendingTask {
            path: r"D:\repo\new-proj".to_string(),
            action: "tracking".to_string(),
            started_at_unix: 100,
            message: None,
        }];
        assert_eq!(
            GortexService::find_blocking_indexing_project_in(&terminal_details, &new_pending),
            Some(r"D:\repo\new-proj".to_string())
        );
        assert!(GortexService::is_target_indexing_in(
            r"D:\repo\new-proj",
            &terminal_details,
            &new_pending
        ));

        // daemon 停止且非触发中时，merge 不应把 stopped 强行翻成 indexing
        let mut stopped_details = vec![stopped_proj.clone()];
        GortexService::merge_pending_tracking_into_details(
            &mut stopped_details,
            &pending_for_stopped,
            std::slice::from_ref(&stopped_proj.path),
            false,
        );
        assert_eq!(stopped_details[0].status, "stopped");

        // starting（daemon 初始化开库中）不得阻塞新的 track，且仅匹配 pending tracking 的项才升为 indexing
        let starting_proj = GortexProjectInfo {
            path: r"D:\repo\booting".to_string(),
            name: "booting".to_string(),
            status: "starting".to_string(),
            tracked: true,
            ..Default::default()
        };
        let other_starting_proj = GortexProjectInfo {
            path: r"D:\repo\booting-other".to_string(),
            name: "booting-other".to_string(),
            status: "starting".to_string(),
            tracked: true,
            ..Default::default()
        };
        assert_eq!(
            GortexService::find_blocking_indexing_project_in(
                &[starting_proj.clone(), other_starting_proj.clone()],
                &[],
            ),
            None
        );
        let mut starting_details = vec![starting_proj.clone(), other_starting_proj.clone()];
        let pending_booting = vec![GortexPendingTask {
            path: starting_proj.path.clone(),
            action: "tracking".to_string(),
            started_at_unix: 100,
            message: None,
        }];
        GortexService::merge_pending_tracking_into_details(
            &mut starting_details,
            &pending_booting,
            &[starting_proj.path.clone(), other_starting_proj.path.clone()],
            true,
        );
        assert_eq!(starting_details[0].status, "indexing");
        assert_eq!(starting_details[1].status, "starting");
    }

    #[test]
    fn test_bridge_unbound_relay_pipeline_preserves_workspace_repos_and_errors() {
        use std::collections::{BTreeMap, BTreeSet};
        use crate::tools::gortex::bridge::{
            apply_unbound_relay_response_pipeline_with_docs, classify_intercept_request,
            classify_outbound_mcp_rewrite_with_docs, HandshakeRewriteKind, InterceptKind,
            InventoryRepo, ToolErrorTarget, TrackedInventory,
        };
        use crate::tools::gortex::integrations::GORTEX_DEFAULT_PROMPT_FILES;

        let all_docs: BTreeSet<String> = GORTEX_DEFAULT_PROMPT_FILES
            .iter()
            .map(|&s| s.to_string())
            .collect();
        let inv = TrackedInventory {
            repos: vec![InventoryRepo {
                name: "edit-rust".to_string(),
                path: r"C:\EXEXX\edit-rust".to_string(),
                workspace: Some("default".to_string()),
                project: Some("edit-rust".to_string()),
                state: Some("ready".to_string()),
            }],
            projects: BTreeMap::new(),
            active_project: String::new(),
            workspaces: vec!["default".to_string()],
        };

        // 1. Both pending_rewrites and pending_intercepts match `workspace.repos` when docs are enabled
        let repos_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "workspace",
                "arguments": { "operation": "repos", "arguments": { "format": "json", "max_bytes": 52000 } }
            }
        });
        let (_, rewrite_kind) =
            classify_outbound_mcp_rewrite_with_docs(&repos_req, Some(&all_docs))
                .expect("workspace call should register ToolErrorHint");
        assert_eq!(
            rewrite_kind,
            HandshakeRewriteKind::ToolErrorHint(ToolErrorTarget::Workspace)
        );
        let (_, intercept_kind) =
            classify_intercept_request(&repos_req).expect("workspace.repos should intercept");
        assert_eq!(intercept_kind, InterceptKind::WorkspaceRepos);

        // 2. Non-error empty `unbound` response MUST NOT be short-circuited by ToolErrorHint(Workspace)
        let unbound_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "result": {
                "content": [{ "type": "text", "text": r#"{"mode":"unbound","repos":[]}"# }]
            }
        }))
        .unwrap();
        let enriched = apply_unbound_relay_response_pipeline_with_docs(
            &unbound_resp,
            Some(rewrite_kind),
            Some(intercept_kind),
            Some(&all_docs),
            None,
            || inv.clone(),
        )
        .expect("empty unbound workspace.repos response should be enriched");
        let parsed: serde_json::Value = serde_json::from_str(&enriched).unwrap();
        let inner: serde_json::Value =
            serde_json::from_str(parsed["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(inner["mode"], "unbound_global");
        assert_eq!(inner["repos"], serde_json::json!(["edit-rust"]));

        // 3. Same for `workspace.info`
        let info_rewritten = apply_unbound_relay_response_pipeline_with_docs(
            &unbound_resp,
            Some(HandshakeRewriteKind::ToolErrorHint(ToolErrorTarget::Workspace)),
            Some(InterceptKind::WorkspaceInfo),
            Some(&all_docs),
            None,
            || inv.clone(),
        )
        .expect("empty unbound workspace.info response should be enriched");
        let parsed_info: serde_json::Value = serde_json::from_str(&info_rewritten).unwrap();
        let inner_info: serde_json::Value = serde_json::from_str(
            parsed_info["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(inner_info["mode"], "unbound_global");
        assert_eq!(inner_info["repos"], serde_json::json!(["edit-rust"]));

        // 4. Actual tool errors & JSON-RPC errors MUST keep `[Gortex 纠偏]` hints intact
        let tool_err = r#"{"jsonrpc":"2.0","id":8,"result":{"isError":true,"content":[{"type":"text","text":"invalid_argument"}]}}"#;
        let hinted_tool_err = apply_unbound_relay_response_pipeline_with_docs(
            tool_err,
            Some(rewrite_kind),
            Some(InterceptKind::WorkspaceRepos),
            Some(&all_docs),
            None,
            || inv.clone(),
        )
        .expect("tool error should receive correction hint");
        assert!(hinted_tool_err.contains(if test_prompt_is_chinese() {
            "[Gortex 纠偏]"
        } else {
            "[Gortex correction]"
        }));
        assert!(hinted_tool_err.contains(if test_prompt_is_chinese() {
            "查仓库清单"
        } else {
            "workspace"
        }));
        assert!(!hinted_tool_err.contains("unbound_global"));

        let rpc_err = r#"{"jsonrpc":"2.0","id":9,"error":{"code":-32602,"message":"bad params"}}"#;
        let hinted_rpc_err = apply_unbound_relay_response_pipeline_with_docs(
            rpc_err,
            Some(rewrite_kind),
            Some(InterceptKind::WorkspaceRepos),
            Some(&all_docs),
            None,
            || inv.clone(),
        )
        .expect("rpc error should receive correction hint");
        assert!(hinted_rpc_err.contains(if test_prompt_is_chinese() {
            "[Gortex 纠偏]"
        } else {
            "[Gortex correction]"
        }));
        assert!(hinted_rpc_err.contains(if test_prompt_is_chinese() {
            "查仓库清单"
        } else {
            "workspace"
        }));

        // 5. Already-populated `active_project` response MUST pass through untouched
        let active_resp = serde_json::to_string(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "result": {
                "content": [{ "type": "text", "text": r#"{"project":"","repos":[{"path":"C:\\EXEXX\\edit-rust","prefix":"edit-rust"}]}"# }]
            }
        }))
        .unwrap();
        assert!(apply_unbound_relay_response_pipeline_with_docs(
            &active_resp,
            Some(rewrite_kind),
            Some(InterceptKind::ActiveProject),
            Some(&all_docs),
            None,
            || inv.clone(),
        )
        .is_none());
    }

    #[test]
    fn test_filter_gortex_pids_by_role_excludes_short_cli_and_distinguishes_mcp() {
        use crate::tools::gortex::service::filter_gortex_pids_by_role;
        use std::collections::{HashMap, HashSet};

        let all_pids = vec![101, 102, 103, 104, 105, 106];
        let mut active_cli = HashSet::new();
        active_cli.insert(106);
        let known_daemon_pids = vec![101, 105];

        let mut cmdlines = HashMap::new();
        cmdlines.insert(
            101,
            r#""C:\EXEXX\Gortex\bin\gortex.exe" daemon start --detach"#.to_string(),
        );
        cmdlines.insert(
            102,
            r#""C:\EXEXX\Gortex\bin\gortex.exe" mcp"#.to_string(),
        );
        cmdlines.insert(
            103,
            r#""C:\EXEXX\Gortex\bin\gortex.exe" track "D:\repo\foo""#.to_string(),
        );
        cmdlines.insert(
            104,
            r#""C:\EXEXX\Gortex\bin\gortex.exe" daemon status --format json"#.to_string(),
        );
        // 105 has empty/unavailable cmdline but matches known_daemon_pids; 106 is in active_cli

        // 1. Daemon liveness mode (`include_mcp_clients = false`): only real daemon PIDs remain
        let daemon_only = filter_gortex_pids_by_role(
            all_pids.clone(),
            &active_cli,
            &known_daemon_pids,
            &cmdlines,
            false,
            |_| true,
        );
        assert_eq!(daemon_only, vec![101, 105]);

        // 2. Status / MCP client accounting mode (`include_mcp_clients = true`): keeps Daemon + McpClient, drops external ShortCli
        let with_mcp = filter_gortex_pids_by_role(
            all_pids,
            &active_cli,
            &known_daemon_pids,
            &cmdlines,
            true,
            |_| true,
        );
        assert_eq!(with_mcp, vec![101, 102, 105]);
    }

    #[test]
    fn test_find_stalled_unloaded_tracking_tasks_handles_unindexed_retry_stall() {
        use crate::tools::gortex::reconcile::find_stalled_unloaded_tracking_tasks;
        use std::collections::HashMap;

        let target = r"E:\repo\unloaded-one";
        let loading_repo = r"E:\repo\loading-two";
        let pending = vec![
            GortexPendingTask {
                path: target.to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
            GortexPendingTask {
                path: loading_repo.to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
        ];
        let daemon_projs = vec![
            GortexProjectInfo {
                path: target.to_string(),
                name: "unloaded-one".to_string(),
                status: "unindexed".to_string(),
                tracked: true,
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: loading_repo.to_string(),
                name: "loading-two".to_string(),
                status: "indexing".to_string(),
                tracked: true,
                in_daemon: true,
                ..Default::default()
            },
        ];
        let mut counts = HashMap::new();
        counts.insert(target.to_ascii_lowercase(), 5);
        counts.insert(loading_repo.to_ascii_lowercase(), 10);

        // Must stay empty while trigger is still running or daemon is starting
        assert!(find_stalled_unloaded_tracking_tasks(
            &pending,
            &daemon_projs,
            true,
            false,
            true,
            &counts,
            5,
        )
        .is_empty());
        assert!(find_stalled_unloaded_tracking_tasks(
            &pending,
            &daemon_projs,
            true,
            true,
            false,
            &counts,
            5,
        )
        .is_empty());

        // Below threshold -> empty
        let mut low_counts = HashMap::new();
        low_counts.insert(target.to_ascii_lowercase(), 4);
        assert!(find_stalled_unloaded_tracking_tasks(
            &pending,
            &daemon_projs,
            true,
            false,
            false,
            &low_counts,
            5,
        )
        .is_empty());

        // Reached threshold while daemon steady & unloaded -> only unindexed item is returned; active "indexing" item stays untouched
        assert_eq!(
            find_stalled_unloaded_tracking_tasks(
                &pending,
                &daemon_projs,
                true,
                false,
                false,
                &counts,
                5,
            ),
            vec![target.to_string()]
        );
    }

    #[test]
    fn test_daemon_start_lock_serializes_and_releases() {
        let uniq = format!(
            "gortex_start_lock_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(uniq);
        let lock_file = root.join("run").join(".bridge-daemon-start.lock");

        {
            let guard = GortexService::acquire_daemon_start_lock(&root)
                .expect("should acquire shared daemon start lock");
            assert!(lock_file.is_file());
            drop(guard);
        }
        assert!(!lock_file.exists(), "lock file must be removed on Drop");

        let reacquired = GortexService::acquire_daemon_start_lock(&root);
        assert!(reacquired.is_some());
        drop(reacquired);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_normalize_probe_repo_status_maps_all_daemon_states() {
        use crate::tools::gortex::service::normalize_probe_repo_status;

        assert_eq!(normalize_probe_repo_status(""), "unindexed");
        assert_eq!(normalize_probe_repo_status("loading"), "indexing");
        assert_eq!(normalize_probe_repo_status("indexing"), "indexing");
        assert_eq!(normalize_probe_repo_status("UNINITIALIZED"), "indexing");
        assert_eq!(normalize_probe_repo_status("identity_pending"), "identity_pending");
        assert_eq!(normalize_probe_repo_status("unloaded"), "unindexed");
        assert_eq!(normalize_probe_repo_status("unindexed"), "unindexed");
        assert_eq!(normalize_probe_repo_status("missing"), "missing");
        assert_eq!(normalize_probe_repo_status("degraded"), "degraded");
        assert_eq!(normalize_probe_repo_status("empty"), "empty");
        assert_eq!(normalize_probe_repo_status("stopped"), "stopped");
        assert_eq!(normalize_probe_repo_status("ready"), "ready");
        assert_eq!(normalize_probe_repo_status("failed"), "failed");
        assert_eq!(normalize_probe_repo_status("prefix_collision"), "collision");
        assert_eq!(normalize_probe_repo_status("collision"), "collision");
        assert_eq!(normalize_probe_repo_status("some_unknown_future_state"), "unknown");
    }

    #[test]
    fn test_user_path_patrol_interval_and_change_detection() {
        assert_eq!(
            GORTEX_USER_PATH_PATROL_INTERVAL,
            std::time::Duration::from_secs(300)
        );
        // Initial observation does not emit spurious change; transition true <-> false emits change
        assert!(!GortexService::detect_user_path_patrol_change(None, false));
        assert!(!GortexService::detect_user_path_patrol_change(None, true));
        assert!(!GortexService::detect_user_path_patrol_change(Some(true), true));
        assert!(!GortexService::detect_user_path_patrol_change(Some(false), false));
        assert!(GortexService::detect_user_path_patrol_change(Some(true), false));
        assert!(GortexService::detect_user_path_patrol_change(Some(false), true));
    }

    #[test]
    fn test_find_gortex_dirs_in_is_case_insensitive_and_ignores_files() {
        let uniq = format!(
            "gortex_case_scan_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(uniq);
        std::fs::create_dir_all(&root).unwrap();

        // Empty parent -> no gortex dir
        assert!(GortexService::find_gortex_dirs_in(&root).is_empty());

        // Unrelated directory or plain file named "gortex" should not match
        std::fs::create_dir_all(root.join("gortex-backup")).unwrap();
        let gortex_dir = root.join("gortex");
        std::fs::create_dir_all(&gortex_dir).unwrap();
        let found = GortexService::find_gortex_dirs_in(&root);
        assert_eq!(found.len(), 1);
        assert!(found[0]
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.eq_ignore_ascii_case("gortex"))
            .unwrap_or(false));

        std::fs::remove_dir_all(&gortex_dir).unwrap();
        std::fs::write(root.join("GORTEX"), b"not-a-dir").unwrap();
        assert!(GortexService::find_gortex_dirs_in(&root).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_clear_tracked_projects_in_config_file_preserves_mcp_switches() {
        use crate::common::config::{update_app_config_file, AppConfig};

        let uniq = format!(
            "gortex_clear_tracks_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(uniq);
        std::fs::create_dir_all(&root).unwrap();
        let cfg_path = root.join("config.yaml");

        update_app_config_file(&cfg_path, |cfg| {
            cfg.gortex_mcp_enabled = 1;
            cfg.set_platform_mcp_enabled("codex", true);
            cfg.set_project_mcp_enabled(r"C:\repo\demo", true);
            cfg.gortex_tracked_projects = vec![r"C:\repo\demo".to_string()];
        })
        .unwrap();

        let updated = GortexService::clear_tracked_projects_in_config_file(&cfg_path)
            .expect("should clear non-empty tracked projects");
        assert!(updated.gortex_tracked_projects.is_empty());
        // MCP switches remain untouched when user manually deletes Gortex dir
        assert!(updated.is_gortex_mcp_enabled());
        assert!(updated.is_platform_mcp_enabled("codex"));
        assert!(updated.is_project_mcp_enabled(r"C:\repo\demo"));

        // Second call is a no-op returning None
        assert!(GortexService::clear_tracked_projects_in_config_file(&cfg_path).is_none());
        let reloaded = AppConfig::load_or_default(&cfg_path);
        assert!(reloaded.gortex_tracked_projects.is_empty());
        assert!(reloaded.is_gortex_mcp_enabled());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_find_all_gortex_bridge_pids_excludes_self() {
        let pids = crate::common::process::find_all_gortex_bridge_pids();
        assert!(!pids.contains(&std::process::id()));
    }

    #[test]
    fn test_gortex_json_structs_accept_null_arrays() {
        use crate::tools::gortex::bridge::DaemonProbeResult;

        let probe_null: DaemonProbeResult =
            serde_json::from_str(r#"{"tracked_repos":null}"#).expect("null tracked_repos must parse");
        assert!(probe_null.tracked_repos.is_empty());

        let probe_missing: DaemonProbeResult =
            serde_json::from_str(r#"{}"#).expect("missing tracked_repos must parse");
        assert!(probe_missing.tracked_repos.is_empty());

        let probe_null_fields: DaemonProbeResult = serde_json::from_str(
            r#"{"tracked_repos":[{"path":"C:\\repo\\a","prefix":null,"name":null,"workspace":null,"project":null,"state":null}]}"#,
        )
        .expect("null strings in DaemonProbeRepo must parse");
        assert_eq!(probe_null_fields.tracked_repos.len(), 1);
        assert_eq!(probe_null_fields.tracked_repos[0].path, r"C:\repo\a");

        let status_null: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{"version":"v0.64.14","pid":17924,"ready":true,"tracked_repos":null}"#,
        )
        .expect("daemon status with null tracked_repos must parse");
        assert_eq!(status_null.pid, Some(17924));
        assert_eq!(status_null.ready, Some(true));
        assert!(status_null.tracked_repos.is_empty());

        let families_null: GortexFamiliesResponse =
            serde_json::from_str(r#"{"families":null}"#).expect("null families must parse");
        assert!(families_null.families.is_empty());

        let family_nested_null: GortexFamiliesResponse = serde_json::from_str(
            r#"{"families":[{"checkouts":null,"graphs":null}]}"#,
        )
        .expect("null nested checkouts/graphs must parse");
        assert_eq!(family_nested_null.families.len(), 1);
        assert!(family_nested_null.families[0].checkouts.is_empty());
        assert!(family_nested_null.families[0].graphs.is_empty());

        let store_null: Vec<GortexStoreRepoEntry> =
            serde_json::from_str::<Option<Vec<GortexStoreRepoEntry>>>("null")
                .expect("null store list must parse")
                .unwrap_or_default();
        assert!(store_null.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_bridge_win_af_unix_probe_null_tracked_repos_and_protocol_error() {
        use crate::tools::gortex::bridge::{query_daemon_probe_outcome, DaemonProbeOutcome};
        use windows_sys::Win32::Networking::WinSock::{
            accept, bind, closesocket, listen, recv, send, socket, WSAStartup, AF_UNIX,
            INVALID_SOCKET, SOCKADDR_UN, SOCKET_ERROR, SOCK_STREAM, WSADATA,
        };

        let run_mock = |suffix: &str, payload: &'static [u8]| -> DaemonProbeOutcome {
            let sock_path = std::env::temp_dir().join(format!(
                "gortex_bridge_probe_{}_{}.sock",
                suffix,
                std::process::id()
            ));
            let _ = std::fs::remove_file(&sock_path);
            let path_str = sock_path.to_string_lossy().to_string();
            let path_bytes = path_str.as_bytes();
            assert!(path_bytes.len() < 108);

            let outcome = unsafe {
                let mut wsa: WSADATA = std::mem::zeroed();
                assert_eq!(WSAStartup(0x0202, &mut wsa), 0);
                let listener = socket(AF_UNIX as i32, SOCK_STREAM, 0);
                assert_ne!(listener, INVALID_SOCKET);
                let mut addr: SOCKADDR_UN = std::mem::zeroed();
                addr.sun_family = AF_UNIX;
                for (i, &b) in path_bytes.iter().enumerate() {
                    addr.sun_path[i] = b as _;
                }
                assert_ne!(
                    bind(
                        listener,
                        (&addr as *const SOCKADDR_UN).cast(),
                        std::mem::size_of::<SOCKADDR_UN>() as i32,
                    ),
                    SOCKET_ERROR
                );
                assert_ne!(listen(listener, 1), SOCKET_ERROR);

                let server_handle = std::thread::spawn(move || {
                    let client = accept(listener, std::ptr::null_mut(), std::ptr::null_mut());
                    assert_ne!(client, INVALID_SOCKET);
                    let mut buf = [0u8; 4096];
                    for round in 0..2 {
                        let mut acc = Vec::new();
                        loop {
                            let n = recv(client, buf.as_mut_ptr(), buf.len() as i32, 0);
                            assert!(n > 0);
                            acc.extend_from_slice(&buf[..n as usize]);
                            if acc.contains(&b'\n') {
                                break;
                            }
                        }
                        let reply = if round == 0 {
                            b"{\"ok\":true,\"session_id\":\"s-test\"}\n"
                        } else {
                            payload
                        };
                        assert!(send(client, reply.as_ptr(), reply.len() as i32, 0) > 0);
                    }
                    let _ = closesocket(client);
                    let _ = closesocket(listener);
                });

                let res = query_daemon_probe_outcome(&sock_path);
                server_handle.join().unwrap();
                res
            };
            let _ = std::fs::remove_file(&sock_path);
            outcome
        };

        let null_res = run_mock(
            "null_repos",
            b"{\"ok\":true,\"result\":{\"version\":\"v0.64.14+9c9e5c2\",\"pid\":17924,\"ready\":true,\"tracked_repos\":null}}\n",
        );
        assert!(matches!(null_res, DaemonProbeOutcome::Ready(r) if r.tracked_repos.is_empty()));

        let proto_err_res = run_mock(
            "proto_err",
            b"{\"ok\":true,\"result\":{\"tracked_repos\":\"not-an-array\"}}\n",
        );
        assert!(matches!(proto_err_res, DaemonProbeOutcome::ProtocolError(_)));
    }

    #[test]
    fn test_advance_daemon_readiness_tick_fallbacks_and_cancel() {
        use crate::tools::gortex::bridge::DaemonProbeOutcome;
        use crate::tools::gortex::service::{DaemonReadinessPollState, DaemonReadyTick};
        use std::time::Duration;

        // 1. Cancellation breaks immediately
        let mut st = DaemonReadinessPollState::default();
        let tick = GortexService::advance_daemon_readiness_tick(
            &mut st,
            &mut || DaemonProbeOutcome::TransientNotReady("no sock".to_string()),
            &mut || (None, None),
            &mut || false,
            &mut |_| Some(true),
            &mut || true,
            Duration::from_secs(3),
        );
        assert_eq!(tick, DaemonReadyTick::Cancelled);

        // 2. Repeated ProtocolError falls back to CLI alive check -> Ready
        let mut st_cli = DaemonReadinessPollState::default();
        for i in 0..3 {
            let tick = GortexService::advance_daemon_readiness_tick(
                &mut st_cli,
                &mut || DaemonProbeOutcome::ProtocolError("schema mismatch".to_string()),
                &mut || (Some("serving".to_string()), None),
                &mut || true,
                &mut |_| Some(true),
                &mut || false,
                Duration::from_secs(3),
            );
            assert_eq!(
                tick,
                if i < 2 {
                    DaemonReadyTick::Pending
                } else {
                    DaemonReadyTick::Ready
                }
            );
        }

        // 3. Repeated ProtocolError + serving + CLI dead -> Failed instead of infinite spin
        let mut st_fail = DaemonReadinessPollState::default();
        for i in 0..3 {
            let tick = GortexService::advance_daemon_readiness_tick(
                &mut st_fail,
                &mut || DaemonProbeOutcome::ProtocolError("bad json".to_string()),
                &mut || (Some("serving".to_string()), None),
                &mut || false,
                &mut |_| Some(true),
                &mut || false,
                Duration::from_secs(3),
            );
            if i < 2 {
                assert_eq!(tick, DaemonReadyTick::Pending);
            } else {
                assert!(matches!(tick, DaemonReadyTick::Failed(m) if m.contains("探针协议异常")));
            }
        }

        // 4. Persistent serving phase + TransientNotReady probe recovers via CLI fallback on 10th tick
        let mut st_srv = DaemonReadinessPollState::default();
        for i in 0..10 {
            let tick = GortexService::advance_daemon_readiness_tick(
                &mut st_srv,
                &mut || DaemonProbeOutcome::TransientNotReady("refused".to_string()),
                &mut || (Some("serving".to_string()), None),
                &mut || true,
                &mut |_| Some(true),
                &mut || false,
                Duration::from_secs(3),
            );
            assert_eq!(
                tick,
                if i < 9 {
                    DaemonReadyTick::Pending
                } else {
                    DaemonReadyTick::Ready
                }
            );
        }

        // 5. Dead process after grace window yields ProcessExited after 2 confirmed false checks
        let mut st_exit = DaemonReadinessPollState::default();
        let tick1 = GortexService::advance_daemon_readiness_tick(
            &mut st_exit,
            &mut || DaemonProbeOutcome::TransientNotReady("no sock".to_string()),
            &mut || (None, None),
            &mut || false,
            &mut |_| Some(false),
            &mut || false,
            Duration::ZERO,
        );
        assert_eq!(tick1, DaemonReadyTick::Pending);
        let tick2 = GortexService::advance_daemon_readiness_tick(
            &mut st_exit,
            &mut || DaemonProbeOutcome::TransientNotReady("no sock".to_string()),
            &mut || (None, None),
            &mut || false,
            &mut |_| Some(false),
            &mut || false,
            Duration::ZERO,
        );
        assert_eq!(tick2, DaemonReadyTick::ProcessExited);
    }

    #[test]
    fn test_should_trigger_shield_patrol_and_pre_admission_detection() {
        use crate::tools::gortex::service::TrackTriggerStage;
        use std::time::Duration;

        // While daemon is migrating/starting, PreparingDaemon shields patrol indefinitely
        assert!(GortexService::should_trigger_shield_patrol(
            TrackTriggerStage::PreparingDaemon,
            Duration::from_secs(3600),
            false,
            true,
            false,
            false,
        ));

        // Once daemon is serving and unseen, PreparingDaemon only shields during grace window (< 15s)
        assert!(GortexService::should_trigger_shield_patrol(
            TrackTriggerStage::PreparingDaemon,
            Duration::from_secs(5),
            true,
            false,
            false,
            false,
        ));
        assert!(!GortexService::should_trigger_shield_patrol(
            TrackTriggerStage::PreparingDaemon,
            Duration::from_secs(16),
            true,
            false,
            false,
            false,
        ));

        // InvokingCli shields while CLI child is genuinely running
        assert!(GortexService::should_trigger_shield_patrol(
            TrackTriggerStage::InvokingCli,
            Duration::from_secs(600),
            true,
            false,
            true,
            false,
        ));

        // Pre-admission detection distinguishes pending-only from config/daemon accepted
        let target = r"E:\aex\Documents\FlClash-0.9.0\FlClash-0.9.0";
        let pending = vec![GortexPendingTask {
            path: target.to_string(),
            action: "tracking".to_string(),
            started_at_unix: 100,
            message: None,
        }];
        let pre_detail = vec![GortexProjectInfo {
            path: target.to_string(),
            name: "FlClash-0.9.0".to_string(),
            status: "indexing".to_string(),
            tracked: true,
            in_config: false,
            in_daemon: false,
            ..Default::default()
        }];
        assert!(GortexService::is_pre_admission_pending_only(
            target,
            &pre_detail,
            &pending
        ));

        let admitted_detail = vec![GortexProjectInfo {
            path: target.to_string(),
            name: "FlClash-0.9.0".to_string(),
            status: "indexing".to_string(),
            tracked: true,
            in_config: true,
            in_daemon: false,
            ..Default::default()
        }];
        assert!(!GortexService::is_pre_admission_pending_only(
            target,
            &admitted_detail,
            &pending
        ));
    }

    #[test]
    fn test_status_json_parse_failure_and_store_error_classification() {
        use crate::tools::gortex::bridge::{DaemonProbeOutcome, DaemonProbeRepo, DaemonProbeResult};
        use crate::tools::gortex::reconcile::{
            evaluate_managed_db_reconciliation, ManagedDbReconcileInput,
        };
        use crate::tools::gortex::service::{
            classify_store_repos_cli_output, resolve_daemon_status_json_parse_failure,
            StoreQueryError,
        };

        // 1. Daemon status JSON parse failure must NOT fabricate serving=true with empty list
        let (degraded_projs, degraded_health, degraded_active) =
            resolve_daemon_status_json_parse_failure(DaemonProbeOutcome::TransientNotReady(
                "no sock".to_string(),
            ));
        assert!(degraded_projs.is_empty());
        assert_eq!(degraded_health, "degraded");
        assert!(!degraded_active);

        // When AF_UNIX probe succeeds, fallback preserves actual repo states (including failed/collision)
        let (probe_projs, probe_health, probe_active) =
            resolve_daemon_status_json_parse_failure(DaemonProbeOutcome::Ready(DaemonProbeResult {
                tracked_repos: vec![
                    DaemonProbeRepo {
                        path: r"D:\repo\bad".to_string(),
                        state: "failed".to_string(),
                        ..Default::default()
                    },
                    DaemonProbeRepo {
                        path: r"D:\repo\col".to_string(),
                        state: "prefix_collision".to_string(),
                        ..Default::default()
                    },
                ],
            }));
        assert!(probe_active);
        assert_eq!(probe_health, "serving");
        assert_eq!(probe_projs.len(), 2);
        assert_eq!(probe_projs[0].status, "failed");
        assert_eq!(probe_projs[1].status, "collision");

        // 2. Store CLI output classification separates transient locks from protocol/decode failures
        assert!(matches!(
            classify_store_repos_cli_output(true, b"not-json", b""),
            Err(StoreQueryError::Protocol(_))
        ));
        assert!(matches!(
            classify_store_repos_cli_output(false, b"", b"unknown flag: --json"),
            Err(StoreQueryError::Protocol(_))
        ));
        assert!(matches!(
            classify_store_repos_cli_output(false, b"", b"database is locked"),
            Err(StoreQueryError::Transient(_))
        ));
        assert_eq!(
            classify_store_repos_cli_output(true, b"null", b"").unwrap(),
            Vec::new()
        );

        // 3. Pending tracking with failed/collision status must fail fast (never marked completed or indexing)
        let failed_path = r"C:\repo\failed-repo";
        let col_path = r"C:\repo\collision-repo";
        let pending_id_path = r"C:\repo\pending-id";
        let daemon_projs = vec![
            GortexProjectInfo {
                path: failed_path.to_string(),
                status: "failed".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: col_path.to_string(),
                status: "collision".to_string(),
                in_daemon: true,
                ..Default::default()
            },
            GortexProjectInfo {
                path: pending_id_path.to_string(),
                status: "identity_pending".to_string(),
                in_daemon: true,
                ..Default::default()
            },
        ];
        let pending = vec![
            GortexPendingTask {
                path: failed_path.to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
            GortexPendingTask {
                path: col_path.to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
            GortexPendingTask {
                path: pending_id_path.to_string(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
        ];
        assert!(!GortexService::is_project_info_indexing(&daemon_projs[0], &pending));
        assert!(!GortexService::is_project_info_indexing(&daemon_projs[1], &pending));
        assert!(GortexService::is_project_info_indexing(&daemon_projs[2], &pending));

        let input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: false,
            daemon_projs: &daemon_projs,
            families: &[],
            config_paths: &[],
            pending_tasks: &pending,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &std::collections::HashMap::new(),
            miss_threshold: 3,
        };
        let plan = evaluate_managed_db_reconciliation(&input, |_| true);
        assert!(plan.completed_tracking.is_empty());
        assert_eq!(
            plan.failed_tracking,
            vec![
                (failed_path.to_string(), "failed".to_string()),
                (col_path.to_string(), "collision".to_string()),
            ]
        );
    }

    #[test]
    fn test_evaluate_untrack_patrol_step_state_machine() {
        use crate::tools::gortex::service::{
            evaluate_untrack_patrol_step, UntrackPatrolAction, UntrackPatrolSnapshot,
            UntrackWorkflowStage, UntrackWorkflowState,
        };

        let target = r"D:\repo\demo".to_string();
        let keys = vec![target.clone()];

        // 1. WaitingDaemonReady -> WaitingNotIndexing -> StartPurge (with no time cap)
        let mut st = UntrackWorkflowState {
            clean_path: target.clone(),
            stage: UntrackWorkflowStage::WaitingDaemonReady {
                started_for_cleanup: true,
            },
            pre_keys: keys.clone(),
        };
        assert_eq!(
            evaluate_untrack_patrol_step(
                &mut st,
                &UntrackPatrolSnapshot {
                    daemon_projs: &[],
                    config_paths: &[],
                    store_repos: &[],
                    store_available: false,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: false,
                    daemon_starting: true,
                    any_process_alive: true,
                }
            ),
            UntrackPatrolAction::None
        );
        let indexing_projs = vec![GortexProjectInfo {
            path: target.clone(),
            status: "indexing".to_string(),
            in_daemon: true,
            ..Default::default()
        }];
        assert_eq!(
            evaluate_untrack_patrol_step(
                &mut st,
                &UntrackPatrolSnapshot {
                    daemon_projs: &indexing_projs,
                    config_paths: &[],
                    store_repos: &[],
                    store_available: false,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                }
            ),
            UntrackPatrolAction::None
        );
        assert!(matches!(
            st.stage,
            UntrackWorkflowStage::WaitingNotIndexing { started_for_cleanup: true }
        ));
        let ready_projs = vec![GortexProjectInfo {
            path: target.clone(),
            status: "ready".to_string(),
            in_daemon: true,
            ..Default::default()
        }];
        assert_eq!(
            evaluate_untrack_patrol_step(
                &mut st,
                &UntrackPatrolSnapshot {
                    daemon_projs: &ready_projs,
                    config_paths: &[],
                    store_repos: &[],
                    store_available: false,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                }
            ),
            UntrackPatrolAction::StartPurge {
                started_for_cleanup: true,
            }
        );
        assert_eq!(st.stage, UntrackWorkflowStage::PurgingInFlight);

        // 2. VerifyingPurge: config locked detection after 5 patrol ticks
        let mut st_cfg = UntrackWorkflowState {
            clean_path: target.clone(),
            stage: UntrackWorkflowStage::VerifyingPurge {
                primary_target: target.clone(),
                target_keys: keys.clone(),
                started_for_cleanup: false,
                offline_config_only: false,
                config_locked_ticks: 0,
                store_protocol_err_ticks: 0,
                store_residual_ticks: 0,
                reforget_attempted: false,
            },
            pre_keys: keys.clone(),
        };
        for tick in 0..5 {
            let act = evaluate_untrack_patrol_step(
                &mut st_cfg,
                &UntrackPatrolSnapshot {
                    daemon_projs: &[],
                    config_paths: &keys,
                    store_repos: &[],
                    store_available: true,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                },
            );
            if tick < 4 {
                assert_eq!(act, UntrackPatrolAction::None);
            } else {
                assert!(matches!(act, UntrackPatrolAction::Fail { started_for_cleanup: false, .. }));
            }
        }

        // 3. VerifyingPurge: store residual triggers RetryStoreForget once at tick 5, fails at tick 10
        let mut st_store = UntrackWorkflowState {
            clean_path: target.clone(),
            stage: UntrackWorkflowStage::VerifyingPurge {
                primary_target: target.clone(),
                target_keys: keys.clone(),
                started_for_cleanup: true,
                offline_config_only: false,
                config_locked_ticks: 0,
                store_protocol_err_ticks: 0,
                store_residual_ticks: 0,
                reforget_attempted: false,
            },
            pre_keys: keys.clone(),
        };
        let residual_rows = vec![GortexStoreRepoEntry {
            path: target.clone(),
            indexed: true,
            ..Default::default()
        }];
        for tick in 1..=10 {
            let act = evaluate_untrack_patrol_step(
                &mut st_store,
                &UntrackPatrolSnapshot {
                    daemon_projs: &[],
                    config_paths: &[],
                    store_repos: &residual_rows,
                    store_available: true,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                },
            );
            if tick == 5 {
                assert_eq!(
                    act,
                    UntrackPatrolAction::RetryStoreForget {
                        forget_target: target.clone()
                    }
                );
            } else if tick == 10 {
                assert!(matches!(act, UntrackPatrolAction::Fail { started_for_cleanup: true, .. }));
            } else {
                assert_eq!(act, UntrackPatrolAction::None);
            }
        }

        // 4. VerifyingPurge: protocol error fails cleanly after 3 ticks instead of spinning forever
        let mut st_proto = UntrackWorkflowState {
            clean_path: target.clone(),
            stage: UntrackWorkflowStage::VerifyingPurge {
                primary_target: target.clone(),
                target_keys: keys.clone(),
                started_for_cleanup: false,
                offline_config_only: false,
                config_locked_ticks: 0,
                store_protocol_err_ticks: 0,
                store_residual_ticks: 0,
                reforget_attempted: false,
            },
            pre_keys: keys.clone(),
        };
        for tick in 1..=3 {
            let act = evaluate_untrack_patrol_step(
                &mut st_proto,
                &UntrackPatrolSnapshot {
                    daemon_projs: &[],
                    config_paths: &[],
                    store_repos: &[],
                    store_available: false,
                    store_err_is_protocol: true,
                    store_err_msg: Some("bad json"),
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                },
            );
            if tick < 3 {
                assert_eq!(act, UntrackPatrolAction::None);
            } else {
                assert!(matches!(act, UntrackPatrolAction::Fail { .. }));
            }
        }

        // 5. VerifyingPurge: clean daemon + config + store emits FinalizeSuccess
        let mut st_ok = UntrackWorkflowState {
            clean_path: target.clone(),
            stage: UntrackWorkflowStage::VerifyingPurge {
                primary_target: target.clone(),
                target_keys: keys.clone(),
                started_for_cleanup: true,
                offline_config_only: false,
                config_locked_ticks: 0,
                store_protocol_err_ticks: 0,
                store_residual_ticks: 0,
                reforget_attempted: false,
            },
            pre_keys: keys.clone(),
        };
        assert_eq!(
            evaluate_untrack_patrol_step(
                &mut st_ok,
                &UntrackPatrolSnapshot {
                    daemon_projs: &[],
                    config_paths: &[],
                    store_repos: &[],
                    store_available: true,
                    store_err_is_protocol: false,
                    store_err_msg: None,
                    daemon_alive: true,
                    daemon_starting: false,
                    any_process_alive: true,
                }
            ),
            UntrackPatrolAction::FinalizeSuccess {
                target_keys: keys,
                started_for_cleanup: true,
            }
        );
    }

    #[test]
    fn test_evaluate_reconcile_followup_convergence() {
        use crate::tools::gortex::reconcile::{
            evaluate_reconcile_followup_with_tracker, FollowupSteadyTracker,
            ReconcileFollowupInput,
        };

        let mut tracker = FollowupSteadyTracker::default();
        let proj_only = vec![r"C:\repo\project-only".to_string()];

        // Unloaded config entry stays active for ticks 1..2, then settles at tick 3
        let input_proj_only = ReconcileFollowupInput {
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            store_err_is_protocol: false,
            daemon_projs: &[],
            config_paths: &proj_only,
            families: &[],
            updated_tracked: &[],
            pending_tasks: &[],
            suppressed_paths: &[],
            changed_or_reloaded: false,
        };
        for tick in 1..=3 {
            let keep =
                evaluate_reconcile_followup_with_tracker(&mut tracker, &input_proj_only, |_| true);
            if tick < 3 {
                assert!(keep);
                assert!(tracker.settled_paths.is_empty());
            } else {
                assert!(!keep);
                assert_eq!(tracker.settled_paths, proj_only);
            }
        }

        // Any active indexing repo keeps followup active without capping
        let indexing = vec![GortexProjectInfo {
            path: r"C:\repo\big".to_string(),
            status: "indexing".to_string(),
            in_daemon: true,
            ..Default::default()
        }];
        let input_indexing = ReconcileFollowupInput {
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            store_err_is_protocol: false,
            daemon_projs: &indexing,
            config_paths: &proj_only,
            families: &[],
            updated_tracked: &[],
            pending_tasks: &[],
            suppressed_paths: &[],
            changed_or_reloaded: false,
        };
        assert!(evaluate_reconcile_followup_with_tracker(
            &mut tracker,
            &input_indexing,
            |_| true
        ));
    }

    #[test]
    fn test_bridge_fatal_socket_path_and_handshake_classification() {
        use crate::tools::gortex::bridge::{
            classify_dial_mcp_handshake_ack, query_daemon_probe_outcome, DaemonProbeOutcome,
            DialMcpError,
        };

        assert!(matches!(
            classify_dial_mcp_handshake_ack("not-json"),
            Err(DialMcpError::Fatal(_))
        ));
        assert!(matches!(
            classify_dial_mcp_handshake_ack(r#"{"ok":false,"error_code":"bad_mode","error_msg":"rejected"}"#),
            Err(DialMcpError::Fatal(m)) if m.contains("rejected")
        ));
        assert_eq!(
            classify_dial_mcp_handshake_ack(r#"{"ok":true,"session_id":"s1"}"#).unwrap(),
            "s1"
        );

        #[cfg(target_os = "windows")]
        {
            let overlong_path = std::path::PathBuf::from(format!(
                r"C:\{}\daemon.sock",
                "a".repeat(120)
            ));
            assert!(matches!(
                query_daemon_probe_outcome(&overlong_path),
                DaemonProbeOutcome::ProtocolError(msg) if msg.contains("无效的 AF_UNIX socket 路径长度")
            ));
        }
    }

    #[test]
    fn test_gortex_daemon_status_rebuild_work_outstanding_and_lane_classification() {
        use crate::tools::gortex::service::{
            classify_gortex_daemon_repo_with_status, GortexService,
        };
        use crate::tools::gortex::types::{
            GortexDaemonStatusJsonResponse, GortexDaemonTrackedRepo,
        };

        // 1. Null resilience for newly added daemon status fields
        let null_extras: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{
                "ready": true,
                "enrichment_complete": null,
                "work_outstanding": null,
                "repository_lanes": null,
                "build_lane": null,
                "tracked_repos": [
                    {
                        "prefix": "AppA",
                        "path": "C:\\repo\\AppA",
                        "files": 100,
                        "nodes": 2000,
                        "rebuilding": false,
                        "rebuild_phase": null
                    }
                ]
            }"#,
        )
        .expect("daemon status with null extended fields must parse");
        assert_eq!(null_extras.tracked_repos.len(), 1);
        assert_eq!(
            classify_gortex_daemon_repo_with_status(&null_extras.tracked_repos[0], &null_extras),
            ("ready", false, false)
        );

        // 2. Explicit rebuilding flag or IndexRepo lane / active retrack_in_progress blocks "ready"
        let lane_rebuilding: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{
                "ready": true,
                "enrichment_complete": false,
                "tracked_repos": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "path": "E:\\repo\\FlClash-0.9.0",
                        "files": 1302,
                        "nodes": 27336,
                        "loading": false
                    }
                ],
                "repository_lanes": [
                    {
                        "repo": "FlClash-0.9.0",
                        "holder": {
                            "kind": "indexer.MultiIndexer.IndexRepo",
                            "batch": null
                        }
                    }
                ]
            }"#,
        )
        .expect("parse IndexRepo lane");
        assert_eq!(
            classify_gortex_daemon_repo_with_status(
                &lane_rebuilding.tracked_repos[0],
                &lane_rebuilding
            ),
            ("indexing", true, true)
        );

        let work_rebuilding: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{
                "ready": true,
                "tracked_repos": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "path": "E:\\repo\\FlClash-0.9.0",
                        "files": 1302,
                        "nodes": 27336
                    }
                ],
                "work_outstanding": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "kind": "retrack_in_progress",
                        "phase": "replace",
                        "recovery_stopped": false
                    }
                ]
            }"#,
        )
        .expect("parse retrack_in_progress");
        assert_eq!(
            classify_gortex_daemon_repo_with_status(
                &work_rebuilding.tracked_repos[0],
                &work_rebuilding
            ),
            ("indexing", true, true)
        );

        // Stopped recovery must NOT falsely lock repo in "indexing"
        let stopped_work: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{
                "ready": true,
                "tracked_repos": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "path": "E:\\repo\\FlClash-0.9.0",
                        "files": 1302,
                        "nodes": 27336
                    }
                ],
                "work_outstanding": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "kind": "retrack_in_progress",
                        "recovery_stopped": true
                    }
                ]
            }"#,
        )
        .expect("parse stopped recovery work");
        assert_eq!(
            classify_gortex_daemon_repo_with_status(&stopped_work.tracked_repos[0], &stopped_work),
            ("ready", false, false)
        );

        // 3. Slow enrichment / non-full repair sets background_busy without blocking ready
        let enriching_only: GortexDaemonStatusJsonResponse = serde_json::from_str(
            r#"{
                "ready": true,
                "enrichment_complete": false,
                "tracked_repos": [
                    {
                        "prefix": "FlClash-0.9.0",
                        "path": "E:\\repo\\FlClash-0.9.0",
                        "files": 1302,
                        "nodes": 27336
                    }
                ],
                "repository_lanes": [
                    {
                        "repo": "FlClash-0.9.0",
                        "holder": {
                            "kind": "indexer.ContractStuckRepair.repairHeld",
                            "batch": { "requests": 1, "paths": 3, "full": false }
                        }
                    }
                ]
            }"#,
        )
        .expect("parse non-blocking enrichment");
        assert_eq!(
            classify_gortex_daemon_repo_with_status(
                &enriching_only.tracked_repos[0],
                &enriching_only
            ),
            ("ready", false, true)
        );

        // 4. Missing path still takes precedence over rebuilding
        let missing_rebuilding = GortexDaemonTrackedRepo {
            missing: true,
            rebuilding: true,
            ..Default::default()
        };
        assert_eq!(
            classify_gortex_daemon_repo_with_status(&missing_rebuilding, &null_extras).0,
            "missing"
        );

        // Verify track completed notice formatting ignores overwrite when failures exist
        assert_eq!(
            GortexService::format_track_completed_notice(
                &[r"E:\repo\FlClash".to_string()],
                &[],
                &[],
                &[],
            ),
            Some("Gortex 建图已完成并入库就绪: E:\\repo\\FlClash".to_string())
        );
        assert_eq!(
            GortexService::format_track_completed_notice(
                &[r"C:\a".to_string(), r"C:\b".to_string()],
                &[],
                &[],
                &[],
            ),
            Some("已完成 2 个项目的 Gortex 建图并入库就绪。".to_string())
        );
        assert_eq!(
            GortexService::format_track_completed_notice(
                &[r"C:\a".to_string()],
                &[(r"C:\b".to_string(), "collision".to_string())],
                &[],
                &[],
            ),
            None
        );
    }

    #[test]
    fn test_reconcile_blocks_rebuilding_repo_and_track_strategy() {
        use crate::tools::gortex::bridge::{DaemonProbeRepo, DaemonProbeResult};
        use crate::tools::gortex::reconcile::{
            evaluate_managed_db_reconciliation, ManagedDbReconcileInput,
        };
        use crate::tools::gortex::service::{
            choose_track_execution_plan, should_reload_after_track, GortexService,
            TrackExecutionPlan,
        };
        use crate::tools::gortex::types::{GortexPendingTask, GortexStoreRepoEntry};

        // 1. Even if status is stale/ready in store, rebuilding=true keeps pending task alive
        let p = r"C:\repo\rebuilding";
        let daemon_projs = vec![GortexProjectInfo {
            path: p.to_string(),
            status: "ready".to_string(),
            rebuilding: true,
            in_daemon: true,
            ..Default::default()
        }];
        let store_repos = vec![GortexStoreRepoEntry {
            path: p.to_string(),
            indexed: true,
            ..Default::default()
        }];
        let pending = vec![GortexPendingTask {
            path: p.to_string(),
            action: "tracking".to_string(),
            started_at_unix: 100,
            message: None,
        }];
        let input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &store_repos,
            store_available: true,
            daemon_projs: &daemon_projs,
            families: &[],
            config_paths: &[p.to_string()],
            pending_tasks: &pending,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &std::collections::HashMap::new(),
            miss_threshold: 3,
        };
        let plan = evaluate_managed_db_reconciliation(&input, |_| true);
        assert!(plan.completed_tracking.is_empty());

        // 2. Execution strategy minimizes duplicate reload / second full IndexRepo
        assert_eq!(
            choose_track_execution_plan(false, true, true),
            TrackExecutionPlan::AlreadyAdmittedByStart
        );
        assert_eq!(
            choose_track_execution_plan(true, true, false),
            TrackExecutionPlan::DaemonReloadThenFallbackTrack
        );
        assert_eq!(
            choose_track_execution_plan(true, false, false),
            TrackExecutionPlan::CliTrack
        );
        assert_eq!(
            choose_track_execution_plan(false, true, false),
            TrackExecutionPlan::DaemonReloadThenFallbackTrack
        );

        assert!(!should_reload_after_track(false, false, true, false, true));
        assert!(!should_reload_after_track(true, false, true, false, true));
        assert!(!should_reload_after_track(false, true, false, false, true));
        assert!(should_reload_after_track(false, true, true, false, true));
        assert!(should_reload_after_track(true, false, false, true, true));
        assert!(should_reload_after_track(true, false, false, false, false));

        // 3. probe_has_active_repo excludes failed/collision/unloaded entries
        let keys = vec![r"C:\repo\x".to_string()];
        let probe_rejected = DaemonProbeResult {
            tracked_repos: vec![DaemonProbeRepo {
                path: r"C:\repo\x".to_string(),
                state: "prefix_collision".to_string(),
                ..Default::default()
            }],
        };
        assert!(!GortexService::probe_has_active_repo(
            Some(&probe_rejected),
            &keys
        ));
        let probe_ok = DaemonProbeResult {
            tracked_repos: vec![DaemonProbeRepo {
                path: r"C:\repo\x".to_string(),
                state: "ready".to_string(),
                ..Default::default()
            }],
        };
        assert!(GortexService::probe_has_active_repo(Some(&probe_ok), &keys));
    }

    #[test]
    fn test_duplicate_track_guard_and_degraded_reconcile_settlement() {
        use crate::tools::gortex::reconcile::{
            evaluate_managed_db_reconciliation, ManagedDbReconcileInput,
        };
        use crate::tools::gortex::service::GortexService;
        use crate::tools::gortex::types::{
            GortexCheckoutRemoval, GortexPendingTask, GortexProjectInfo, GortexRepoCheckout,
            GortexRepoFamily,
        };

        let ready_proj = GortexProjectInfo {
            path: r"E:\repo\ready".to_string(),
            status: "ready".to_string(),
            in_daemon: true,
            tracked: true,
            ..Default::default()
        };
        let empty_proj = GortexProjectInfo {
            path: r"E:\repo\empty".to_string(),
            status: "empty".to_string(),
            in_daemon: true,
            tracked: true,
            ..Default::default()
        };
        let degraded_proj = GortexProjectInfo {
            path: r"E:\repo\degraded".to_string(),
            status: "degraded".to_string(),
            in_daemon: true,
            tracked: true,
            failed_files: 3,
            index_health_error: "parse error".to_string(),
            ..Default::default()
        };
        let unindexed_proj = GortexProjectInfo {
            path: r"E:\repo\unindexed".to_string(),
            status: "unindexed".to_string(),
            in_daemon: true,
            tracked: true,
            ..Default::default()
        };
        let failed_proj = GortexProjectInfo {
            path: r"E:\repo\failed".to_string(),
            status: "failed".to_string(),
            in_daemon: true,
            tracked: true,
            ..Default::default()
        };
        let external_degraded = GortexProjectInfo {
            path: r"E:\repo\ext-degraded".to_string(),
            status: "degraded".to_string(),
            in_daemon: true,
            is_external: true,
            tracked: true,
            ..Default::default()
        };
        let rebuilding_degraded = GortexProjectInfo {
            path: r"E:\repo\rebuilding-degraded".to_string(),
            status: "degraded".to_string(),
            in_daemon: true,
            rebuilding: true,
            tracked: true,
            ..Default::default()
        };

        let details = vec![
            ready_proj.clone(),
            empty_proj,
            degraded_proj.clone(),
            unindexed_proj,
            failed_proj,
            external_degraded.clone(),
            rebuilding_degraded.clone(),
        ];

        assert!(GortexService::check_already_tracked_in(&ready_proj.path, &details).is_some());
        assert!(GortexService::check_already_tracked_in(r"E:\repo\empty", &details).is_some());
        let deg_msg = GortexService::check_already_tracked_in(&degraded_proj.path, &details)
            .expect("degraded repo should block duplicate track");
        assert!(deg_msg.contains("3 个文件解析失败"));
        assert!(deg_msg.contains("parse error"));
        assert!(GortexService::check_already_tracked_in(r"E:\repo\unindexed", &details).is_none());
        assert!(GortexService::check_already_tracked_in(r"E:\repo\failed", &details).is_none());
        assert!(GortexService::check_already_tracked_in(&external_degraded.path, &details).is_none());
        assert!(GortexService::check_already_tracked_in(&rebuilding_degraded.path, &details).is_none());

        let pending = vec![
            GortexPendingTask {
                path: degraded_proj.path.clone(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
            GortexPendingTask {
                path: rebuilding_degraded.path.clone(),
                action: "tracking".to_string(),
                started_at_unix: 100,
                message: None,
            },
        ];
        let families = vec![GortexRepoFamily {
            checkouts: vec![GortexRepoCheckout {
                root_path: "E:/repo/degraded".to_string(),
                state: "checkout_ready".to_string(),
                coordinator_live: false,
                removal: GortexCheckoutRemoval { running: false },
            }],
            graphs: vec![],
        }];
        let input = ManagedDbReconcileInput {
            tracked_projects: &[],
            store_repos: &[],
            store_available: false,
            daemon_projs: &[degraded_proj.clone(), external_degraded, rebuilding_degraded],
            families: &families,
            config_paths: &[],
            pending_tasks: &pending,
            suppressed_paths: &[],
            daemon_alive: true,
            daemon_starting: false,
            trigger_active: false,
            miss_counts: &std::collections::HashMap::new(),
            miss_threshold: 3,
        };
        let plan = evaluate_managed_db_reconciliation(&input, |_| true);
        assert_eq!(plan.degraded_tracking, vec![degraded_proj.path]);
        assert!(plan.completed_tracking.is_empty());
        assert!(plan.newly_discovered_projects.is_empty());
    }

    #[test]
    fn test_bilingual_prompt_full_parity_and_guards() {
        use std::collections::BTreeSet;
        use crate::tools::gortex::bridge::{
            build_mcp_initialize_instructions_for_language,
            get_benchmark_templates_for_tool_in_language,
            inject_tool_call_error_hint_for_language,
            rewrite_mcp_tools_list_response_for_language, ToolErrorTarget,
            GORTEX_MCP_INITIALIZE_INSTRUCTIONS, GORTEX_MCP_INITIALIZE_INSTRUCTIONS_EN,
        };
        use crate::tools::gortex::integrations::{
            gortex_builtin_prompt_body_for_language, gortex_embedded_prompt_docs_for_language,
            gortex_prompt_block, prompt_block_matches_language,
            render_gortex_prompt_doc_bytes_for_language, GORTEX_TASK_TRACKING_RULE_EN,
            GORTEX_TASK_TRACKING_RULE_ZH,
        };
        use crate::tools::gortex::prompt_language::{
            all_filenames_for_key, prompt_doc_filename, PromptLanguage, PROMPT_DOC_KEYS,
        };

        let all_keys: BTreeSet<String> = PROMPT_DOC_KEYS.iter().map(|&k| k.to_string()).collect();
        let mut keys_8 = all_keys.clone();
        keys_8.remove("refactor");
        keys_8.remove("other");
        let mut only_required = BTreeSet::new();
        only_required.insert("required".to_string());
        let mut no_required = BTreeSet::new();
        no_required.insert("search".to_string());
        no_required.insert("read".to_string());
        let empty = BTreeSet::new();

        for lang in [PromptLanguage::Chinese, PromptLanguage::English] {
            let todo_rule = match lang {
                PromptLanguage::Chinese => GORTEX_TASK_TRACKING_RULE_ZH,
                PromptLanguage::English => GORTEX_TASK_TRACKING_RULE_EN,
            };
            let base_init = match lang {
                PromptLanguage::Chinese => GORTEX_MCP_INITIALIZE_INSTRUCTIONS,
                PromptLanguage::English => GORTEX_MCP_INITIALIZE_INSTRUCTIONS_EN,
            };
            let required_file = prompt_doc_filename(lang, "required").unwrap();
            let other_file = prompt_doc_filename(lang, "other").unwrap();

            // 1. All 11 tools extract verbatim benchmark templates in both languages
            for tool in [
                "edit", "refactor", "read", "search", "analyze", "relations", "trace", "change",
                "workspace", "workspace_admin", "session",
            ] {
                let tmpl = get_benchmark_templates_for_tool_in_language(lang, tool)
                    .unwrap_or_else(|| panic!("missing {lang:?} template for {tool}"));
                assert!(tmpl.contains(tool));
            }

            // 2. initialize.instructions: None == Some(all), 8/10, 1/10, 0/10 (zero .gortex leak!)
            let init_none = build_mcp_initialize_instructions_for_language(lang, None);
            let init_all = build_mcp_initialize_instructions_for_language(lang, Some(&all_keys));
            assert_eq!(init_none, init_all);
            assert!(init_all.starts_with(base_init));
            assert!(init_all.ends_with(todo_rule));
            let init_8 = build_mcp_initialize_instructions_for_language(lang, Some(&keys_8));
            assert!(init_8.contains(&format!(".gortex/{required_file}")));
            assert!(!init_8.contains("refactor"));
            assert!(init_8.contains("relations"));
            let init_0 = build_mcp_initialize_instructions_for_language(lang, Some(&empty));
            assert!(!init_0.contains(".gortex"), "0/10 init leaked .gortex in {lang:?}: {init_0}");
            assert!(init_0.ends_with(todo_rule));

            // 3. Built-in 7-platform rules: UTF-8 confirmation, no-mixing, 1/10 no `()`, 0/10 no `.gortex`
            let body_all = gortex_builtin_prompt_body_for_language(lang, Some(&all_keys));
            let body_1 = gortex_builtin_prompt_body_for_language(lang, Some(&only_required));
            let body_no_req = gortex_builtin_prompt_body_for_language(lang, Some(&no_required));
            let body_0 = gortex_builtin_prompt_body_for_language(lang, Some(&empty));
            assert!(body_all.contains(&format!(".gortex/{required_file}")));
            assert!(body_all.ends_with(todo_rule));
            assert!(!body_1.contains("()"), "1/10 body has empty parens in {lang:?}: {body_1}");
            assert!(body_1.contains(&format!(".gortex/{required_file}")));
            assert!(!body_no_req.contains(&format!(".gortex/{required_file}")));
            assert!(body_no_req.contains(".gortex/search.md"));
            assert!(body_no_req.contains(".gortex/read.md"));
            assert!(!body_0.contains(".gortex"), "0/10 body leaked .gortex in {lang:?}: {body_0}");
            assert!(prompt_block_matches_language(&gortex_prompt_block(&body_all), lang));
            let other_lang = match lang {
                PromptLanguage::Chinese => PromptLanguage::English,
                PromptLanguage::English => PromptLanguage::Chinese,
            };
            assert!(!prompt_block_matches_language(&gortex_prompt_block(&body_all), other_lang));

            if lang == PromptLanguage::English {
                assert!(body_all.contains("explicit user confirmation in advance"));
                assert!(body_all.contains("mixing host native read/write/search/edit tools"));
                assert!(body_all.contains("tasks/<task-name>.md"));
                assert!(body_all.contains("Checked available tools and confirmed no native Todo/Plan/Steps/Task tool exists"));
            } else {
                assert!(body_all.contains("使用其他编码或格式须事先经用户明确确认"));
                assert!(body_all.contains("严禁与宿主原生读写/搜索/编辑工具混用"));
                assert!(body_all.contains("任务/<任务名称>.md"));
                assert!(body_all.contains("已核查可用工具，确认不存在任何 Todo/Plan/Steps/Task 类原生工具"));
            }

            // 4. Dynamic overview doc rendering in both languages
            let docs = gortex_embedded_prompt_docs_for_language(lang);
            let required_raw = docs
                .iter()
                .find(|(name, _)| name == required_file)
                .map(|(_, b)| b.clone())
                .unwrap();
            assert_eq!(
                render_gortex_prompt_doc_bytes_for_language(lang, required_file, &required_raw, Some(&all_keys)),
                required_raw
            );
            let rendered_8 = String::from_utf8(render_gortex_prompt_doc_bytes_for_language(
                lang,
                required_file,
                &required_raw,
                Some(&keys_8),
            ))
            .unwrap();
            assert!(!rendered_8.contains(".gortex/refactor.md"));
            assert!(!rendered_8.contains(&format!(".gortex/{other_file}")));
            assert!(rendered_8.contains(".gortex/search.md"));

            // 5. tools/list full Contract + capabilities + read.target parity
            let resp_tools = r#"{
                "jsonrpc":"2.0","id":2,
                "result":{"tools":[
                    {"name":"search","description":"s","inputSchema":{"type":"object","properties":{}}},
                    {"name":"read","description":"r","inputSchema":{"type":"object","properties":{"target":{"type":"object"}}}},
                    {"name":"edit","description":"e","inputSchema":{"type":"object","properties":{"operation":{"type":"string"},"changes":{"type":"array"}}}},
                    {"name":"refactor","description":"rf","inputSchema":{"type":"object","properties":{}}},
                    {"name":"capabilities","description":"c","inputSchema":{"type":"object","properties":{}}}
                ]}
            }"#;
            let vt: serde_json::Value = serde_json::from_str(
                &rewrite_mcp_tools_list_response_for_language(lang, resp_tools, Some(&all_keys)).unwrap()
            ).unwrap();
            let tools = vt["result"]["tools"].as_array().unwrap();
            let desc_of = |n: &str| {
                tools.iter().find(|t| t["name"] == n).unwrap()["description"].as_str().unwrap().to_string()
            };
            assert!(desc_of("search").contains("path_prefix"));
            assert!(desc_of("read").contains("max_bytes never truncates"));
            assert!(desc_of("edit").contains("commit_evidence"));
            assert!(desc_of("refactor").contains("FORBIDDEN: options.repo"));
            assert!(desc_of("capabilities").contains(&format!(".gortex/{other_file}")));
            let read_target_desc = tools.iter().find(|t| t["name"] == "read").unwrap()["inputSchema"]["properties"]["target"]["description"]
                .as_str()
                .unwrap();
            assert!(read_target_desc.contains("history"));

            // 6. Full tools/call runtime error guards in both languages
            let mk_err = |msg: &str| {
                serde_json::json!({
                    "jsonrpc":"2.0","id":1,
                    "result":{"isError":true,"content":[{"type":"text","text":msg}]}
                }).to_string()
            };
            let proj_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("projection: build past the deadline"), ToolErrorTarget::Search, Some(&all_keys)).unwrap();
            assert!(proj_hint.contains("search(operation:\\\"text\\\")"));
            let drift_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("base_sha mismatch"), ToolErrorTarget::Edit, Some(&all_keys)).unwrap();
            assert!(drift_hint.contains("base_sha"));
            let timeout_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("mutation_commit=c1"), ToolErrorTarget::Edit, Some(&all_keys)).unwrap();
            assert!(timeout_hint.contains("change(operation:\\\"receipt\\\")"));
            let pending_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("symbol_edit_pending"), ToolErrorTarget::Refactor, Some(&all_keys)).unwrap();
            assert!(pending_hint.contains("require_fresh"));
            let trace_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("accepted_by flow"), ToolErrorTarget::Trace, Some(&all_keys)).unwrap();
            assert!(trace_hint.contains("data.accepted_by"));
            let change_hint = inject_tool_call_error_hint_for_language(lang, &mk_err("accepted_by tests"), ToolErrorTarget::Change, Some(&all_keys)).unwrap();
            assert!(change_hint.contains("data.accepted_by"));
            let unindexed_edit = inject_tool_call_error_hint_for_language(lang, &mk_err("file_not_indexed"), ToolErrorTarget::Edit, Some(&all_keys)).unwrap();
            assert!(!unindexed_edit.contains("no code symbols") && !unindexed_edit.contains("无代码符号"));
        }

        // Disabled-name cleanup list covers both languages for special filenames
        assert_eq!(
            all_filenames_for_key("required"),
            vec!["使用gortex-mcp前必读内容.md", "before-using-gortex-mcp.md"]
        );
        assert_eq!(all_filenames_for_key("other"), vec!["其他.md", "other.md"]);
    }
}

