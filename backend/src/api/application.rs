use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;
use crate::common::downloader::{download_file_with_hash, fetch_github_releases, GithubRelease, GithubReleaseAsset};
use crate::state::AppState;
use tracing::{info, warn};
use std::cmp::Ordering;
use std::path::Path;

const APP_REPO: &str = "nicelic/codex-manager";
const CURRENT_VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Default, Deserialize)]
pub struct UpdateRequest {
    #[serde(default)]
    pub tag_name: Option<String>,
}

/// 语义化版本对比：返回 Ordering (Greater / Equal / Less)
pub fn compare_versions(v1: &str, v2: &str) -> Ordering {
    fn parse_parts(v: &str) -> (Vec<u64>, Option<String>) {
        let clean = v.trim().trim_start_matches(['v', 'V']);
        let (num_part, pre_part) = match clean.split_once('-') {
            Some((num, pre)) => (num, Some(pre.to_string())),
            None => (clean, None),
        };
        let nums: Vec<u64> = num_part
            .split('.')
            .map(|s| s.parse::<u64>().unwrap_or(0))
            .collect();
        (nums, pre_part)
    }

    let (nums1, pre1) = parse_parts(v1);
    let (nums2, pre2) = parse_parts(v2);

    let max_len = nums1.len().max(nums2.len());
    for i in 0..max_len {
        let n1 = nums1.get(i).copied().unwrap_or(0);
        let n2 = nums2.get(i).copied().unwrap_or(0);
        if n1 != n2 {
            return n1.cmp(&n2);
        }
    }

    match (pre1, pre2) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(p1), Some(p2)) => p1.cmp(&p2),
    }
}

/// 检测当前是否运行在开发/源码工作区环境下
pub fn check_is_dev_mode() -> bool {
    if let Ok(val) = std::env::var("CODE_MANAGER_DEV") {
        return val == "1" || val.eq_ignore_ascii_case("true");
    }

    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return false,
    };

    let exe_str = exe.to_string_lossy().to_lowercase();
    if exe_str.contains(r"\target\debug\") || exe_str.contains(r"\target\release\") {
        return true;
    }

    if let Some(parent) = exe.parent() {
        for marker in &["Cargo.toml", "build.bat", "frontend"] {
            if parent.join(marker).exists() {
                return true;
            }
        }
    }

    false
}

/// 从 Release body 中提取指定资产或全局的 SHA-256 校验和
pub fn extract_sha256_for_asset(body: &str, asset_name: &str) -> Option<String> {
    let lines: Vec<&str> = body.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.to_lowercase().contains(&asset_name.to_lowercase()) {
            if i > 0 {
                if let Some(h) = parse_hash_line(lines[i - 1]) {
                    return Some(h);
                }
            }
            if let Some(h) = parse_hash_line(trimmed) {
                return Some(h);
            }
            if i + 1 < lines.len() {
                if let Some(h) = parse_hash_line(lines[i + 1]) {
                    return Some(h);
                }
            }
        }
    }

    // 全文兜底检索
    for line in lines {
        if let Some(h) = parse_hash_line(line) {
            return Some(h);
        }
    }
    None
}

fn parse_hash_line(s: &str) -> Option<String> {
    for part in s.split_whitespace() {
        let clean = part
            .trim()
            .trim_start_matches(|c: char| !c.is_ascii_hexdigit());
        if clean.len() == 64 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(clean.to_lowercase());
        }
    }
    None
}

/// 匹配 Release 中可用的 Windows EXE 资产
fn find_windows_exe_asset(release: &GithubRelease) -> Option<&GithubReleaseAsset> {
    // 优先匹配标准名称 code-Manager-rust.exe
    if let Some(a) = release.assets.iter().find(|a| a.name.eq_ignore_ascii_case("code-Manager-rust.exe")) {
        return Some(a);
    }
    // 其次匹配历史名称 code-Manager.exe
    if let Some(a) = release.assets.iter().find(|a| a.name.eq_ignore_ascii_case("code-Manager.exe")) {
        return Some(a);
    }
    // 再次匹配任意以 .exe 结尾的资产
    release.assets.iter().find(|a| a.name.ends_with(".exe"))
}

pub async fn identity() -> impl IntoResponse {
    let current_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    Json(json!({
        "version": CURRENT_VERSION,
        "is_dev_mode": check_is_dev_mode(),
        "name": "code-Manager-rust",
        "executable_path": current_exe
    }))
}

fn update_error_response(
    status: StatusCode,
    message: impl Into<String>,
) -> (StatusCode, Json<serde_json::Value>) {
    (
        status,
        Json(json!({
            "accepted": false,
            "success": false,
            "message": message.into()
        })),
    )
}

/// 清理历史更新残留的暂存目录、临时批处理与旧版重命名备份文件
pub fn cleanup_stale_update_artifacts(release_dir: &Path) {
    let entries = match std::fs::read_dir(release_dir) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let path = entry.path();

        if path.is_dir() && name.starts_with(".code-manager-staging-") {
            let _ = std::fs::remove_dir_all(&path);
            continue;
        }

        if path.is_file()
            && ((name.starts_with(".code-manager-update-") && name.ends_with(".bat"))
                || ((name.starts_with(".code-manager-staged-")
                    || name.starts_with(".code-manager-old-")
                    || name == ".code-manager-backup.exe")
                    && name.ends_with(".exe")))
        {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// 生成前台 CMD 自更新脚本：仅按精确 PID 停掉 code-Manager-rust.exe 主程序，不触碰 Gortex 等其他进程
pub fn build_update_batch_script(
    target_exe: &Path,
    staged_exe: &Path,
    staging_dir: &Path,
    release_dir: &Path,
    backup_exe: &Path,
    target_pid: u32,
) -> String {
    let config_dir = release_dir.join("config");
    let log_file = config_dir.join("code-Manager-update.log");

    let script = format!(
        r#"@echo off
chcp 65001 >nul

set "TARGET={target}"
set "STAGED={staged}"
set "STAGING_DIR={staging_dir}"
set "TARGET_DIR={release_dir}"
set "CONFIG_DIR={config_dir}"
set "LOG_FILE={log_file}"
set "BACKUP={backup}"
set "TARGET_PID={pid}"

if not exist "%CONFIG_DIR%" mkdir "%CONFIG_DIR%" >nul 2>&1
echo ==================================================
echo   code-Manager-rust 自动更新窗口
echo ==================================================
echo 目标目录: "%TARGET_DIR%"
echo 目标程序: "%TARGET%"
echo 下载文件: "%STAGED%"
echo 目标进程 PID: %TARGET_PID%
echo.
echo [%date% %time%] Update cmd started. Target="%TARGET%" Staged="%STAGED%" TargetPID=%TARGET_PID% >> "%LOG_FILE%"

rem 1. 等待 HTTP 响应发出并先尝试优雅清理托盘，随后仅按 PID 强停当前 code-Manager-rust.exe
echo [1/4] 正在停止 code-Manager-rust.exe (PID: %TARGET_PID%)...
ping -n 2 127.0.0.1 >nul

set /a WAIT_COUNT=0
:wait_pid_loop
tasklist /FI "PID eq %TARGET_PID%" /FO CSV /NH 2>nul | findstr /C:",\"%TARGET_PID%\"," >nul
if errorlevel 1 goto :pid_stopped

taskkill /F /PID %TARGET_PID% >nul 2>&1
set /a WAIT_COUNT+=1
if %WAIT_COUNT% GEQ 20 goto :pid_stop_failed
ping -n 2 127.0.0.1 >nul
goto :wait_pid_loop

:pid_stop_failed
echo [错误] 无法停止 code-Manager-rust.exe 进程，已中止更新。
echo [%date% %time%] ERROR: Failed to stop PID %TARGET_PID%. >> "%LOG_FILE%"
goto :finish_wait

:pid_stopped
echo       已确认原 code-Manager-rust.exe 进程退出。
echo [%date% %time%] Target PID %TARGET_PID% stopped. >> "%LOG_FILE%"

rem 2. 删除目标目录中原有的 code-Manager-rust.exe；若被同映像子桥接进程占用导致 del 失败，则同目录重命名移走
echo [2/4] 正在删除目录中的旧版 code-Manager-rust.exe...
set /a DEL_COUNT=0
:del_target_loop
if not exist "%TARGET%" goto :target_removed
del /f /q "%TARGET%" >nul 2>&1
if not exist "%TARGET%" goto :target_deleted_ok
set /a DEL_COUNT+=1
if %DEL_COUNT% GEQ 4 goto :try_rename_old
ping -n 2 127.0.0.1 >nul
goto :del_target_loop

:target_deleted_ok
echo       已删除旧版程序。
echo [%date% %time%] Old target deleted. >> "%LOG_FILE%"
goto :target_removed

:try_rename_old
echo       旧文件被同目录桥接句柄占用，改用同目录重命名移走...
move /y "%TARGET%" "%BACKUP%" >nul 2>&1
if not exist "%TARGET%" goto :target_renamed_ok
echo [错误] 无法移除或移走旧版 code-Manager-rust.exe。
echo [%date% %time%] ERROR: Failed to delete or rename old target. >> "%LOG_FILE%"
goto :finish_wait

:target_renamed_ok
echo       已移走旧版程序。
echo [%date% %time%] Old target renamed to backup. >> "%LOG_FILE%"

:target_removed
rem 3. 从独立下载目录将已校验的 code-Manager-rust.exe 复制替换到目标目录
echo [3/4] 正在复制新版 code-Manager-rust.exe 到目标目录...
set /a COPY_COUNT=0
:copy_loop
copy /y "%STAGED%" "%TARGET%" >nul 2>&1
if errorlevel 1 goto :copy_retry
if not exist "%TARGET%" goto :copy_retry
echo       替换成功。
echo [%date% %time%] New executable copied to target. >> "%LOG_FILE%"
goto :replace_ok

:copy_retry
set /a COPY_COUNT+=1
if %COPY_COUNT% GEQ 15 goto :copy_failed
ping -n 2 127.0.0.1 >nul
goto :copy_loop

:copy_failed
echo [错误] 复制新版失败，尝试恢复旧版...
echo [%date% %time%] ERROR: Copy failed, restoring backup if available. >> "%LOG_FILE%"
if exist "%BACKUP%" move /y "%BACKUP%" "%TARGET%" >nul 2>&1
goto :launch_target

:replace_ok
if exist "%BACKUP%" del /f /q "%BACKUP%" >nul 2>&1
if exist "%STAGING_DIR%" rmdir /s /q "%STAGING_DIR%" >nul 2>&1

:launch_target
rem 4. 按绝对目录与程序名重新拉起 code-Manager-rust.exe
echo [4/4] 正在启动替换后的 code-Manager-rust.exe...
if not exist "%TARGET%" goto :launch_missing
cd /d "%TARGET_DIR%"
start "" /D "%TARGET_DIR%" "%TARGET%"
if errorlevel 1 goto :launch_failed
ping -n 2 127.0.0.1 >nul
echo       已启动新版程序。
echo [%date% %time%] New target launched. >> "%LOG_FILE%"
goto :finish_wait

:launch_missing
echo [错误] 目标程序不存在，无法启动: "%TARGET%"
echo [%date% %time%] ERROR: Target missing at launch. >> "%LOG_FILE%"
goto :finish_wait

:launch_failed
echo [错误] 拉起新版 code-Manager-rust.exe 失败。
echo [%date% %time%] ERROR: Launch command failed. >> "%LOG_FILE%"

:finish_wait
echo.
echo 处理完成，3 秒后自动关闭此窗口...
timeout /t 3 /nobreak >nul 2>&1 || ping -n 4 127.0.0.1 >nul
(goto) 2>nul & del "%~f0"
"#,
        target = target_exe.to_string_lossy(),
        staged = staged_exe.to_string_lossy(),
        staging_dir = staging_dir.to_string_lossy(),
        release_dir = release_dir.to_string_lossy(),
        config_dir = config_dir.to_string_lossy(),
        log_file = log_file.to_string_lossy(),
        backup = backup_exe.to_string_lossy(),
        pid = target_pid,
    );

    script.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(windows)]
fn spawn_foreground_update_cmd(bat_path: &Path, release_dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x00000010;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x01000000;

    let bat_str = bat_path.to_string_lossy().to_string();
    let spawn_with = |flags: u32| {
        std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "call", &bat_str])
            .current_dir(release_dir)
            .creation_flags(flags)
            .spawn()
    };

    match spawn_with(CREATE_NEW_CONSOLE | CREATE_BREAKAWAY_FROM_JOB) {
        Ok(_) => Ok(()),
        Err(_) => spawn_with(CREATE_NEW_CONSOLE)
            .map(|_| ())
            .map_err(|e| format!("启动前台更新 CMD 窗口失败: {}", e)),
    }
}

#[cfg(not(windows))]
fn spawn_foreground_update_cmd(_bat_path: &Path, _release_dir: &Path) -> Result<(), String> {
    Err("仅支持 Windows 平台自更新".to_string())
}

pub async fn releases(State(state): State<AppState>) -> impl IntoResponse {
    let proxy = {
        let cfg = state.config.read().await;
        if cfg.outbound_proxy.is_empty() {
            None
        } else {
            Some(cfg.outbound_proxy.clone())
        }
    };

    let gh_releases = match fetch_github_releases(APP_REPO, 1, 5, proxy.as_deref()).await {
        Ok(r) => r,
        Err(e) => {
            warn!("获取 GitHub releases 失败: {}", e);
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "current_version": CURRENT_VERSION,
                    "latest_version": CURRENT_VERSION,
                    "has_update": false,
                    "latest_available": false,
                    "is_dev_mode": check_is_dev_mode(),
                    "message": format!("无法连接 GitHub 检查更新: {}", e)
                })),
            );
        }
    };

    let (latest_version, latest_available, asset_name, unavailable_reason) =
        match gh_releases.first() {
            Some(r) => match find_windows_exe_asset(r) {
                Some(a) => (r.tag_name.clone(), true, a.name.clone(), None),
                None => (
                    r.tag_name.clone(),
                    false,
                    String::new(),
                    Some("最新版本暂未提供可用的 Windows 可执行程序 (.exe)".to_string()),
                ),
            },
            None => (CURRENT_VERSION.to_string(), false, String::new(), None),
        };

    let has_update = compare_versions(&latest_version, CURRENT_VERSION) == Ordering::Greater;

    (
        StatusCode::OK,
        Json(json!({
            "current_version": CURRENT_VERSION,
            "latest_version": latest_version,
            "has_update": has_update,
            "latest_available": latest_available,
            "asset_name": asset_name,
            "unavailable_reason": unavailable_reason,
            "is_dev_mode": check_is_dev_mode()
        })),
    )
}

pub async fn update(
    State(state): State<AppState>,
    payload: Option<Json<UpdateRequest>>,
) -> impl IntoResponse {
    if check_is_dev_mode() {
        return update_error_response(
            StatusCode::FORBIDDEN,
            "当前处于源码开发环境，已锁定更新，避免覆盖正在开发的文件",
        );
    }

    let requested_tag = payload
        .and_then(|Json(p)| p.tag_name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    if let Some(ref tag) = requested_tag {
        if compare_versions(tag, CURRENT_VERSION) != Ordering::Greater {
            return update_error_response(
                StatusCode::BAD_REQUEST,
                format!("已禁用历史版本回退，不支持切换到 {}", tag),
            );
        }
    }

    let proxy = {
        let cfg = state.config.read().await;
        if cfg.outbound_proxy.is_empty() {
            None
        } else {
            Some(cfg.outbound_proxy.clone())
        }
    };

    let gh_releases = match fetch_github_releases(APP_REPO, 1, 5, proxy.as_deref()).await {
        Ok(r) => r,
        Err(e) => {
            return update_error_response(
                StatusCode::BAD_GATEWAY,
                format!("获取 GitHub Releases 失败: {}", e),
            );
        }
    };

    let target_release = match gh_releases.into_iter().next() {
        Some(r) => r,
        None => {
            return update_error_response(
                StatusCode::NOT_FOUND,
                "GitHub 仓库中未找到任何可用的 Release 版本",
            );
        }
    };

    let target_tag = target_release.tag_name.clone();
    if compare_versions(&target_tag, CURRENT_VERSION) != Ordering::Greater {
        return update_error_response(
            StatusCode::BAD_REQUEST,
            format!("当前版本 {} 已是最新，不支持回退或重复安装 {}", CURRENT_VERSION, target_tag),
        );
    }

    let asset = match find_windows_exe_asset(&target_release) {
        Some(a) => a.clone(),
        None => {
            return update_error_response(
                StatusCode::BAD_REQUEST,
                format!("版本 {} 未提供 Windows 可执行文件资产 (.exe)", target_tag),
            );
        }
    };

    let raw_exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            return update_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("无法定位当前程序路径: {}", e),
            );
        }
    };
    let current_exe = crate::common::windows::strip_windows_verbatim_prefix(&raw_exe);

    let release_dir = match current_exe.parent() {
        Some(d) => d.to_path_buf(),
        None => {
            return update_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "无法获取当前程序所在目录",
            );
        }
    };

    cleanup_stale_update_artifacts(&release_dir);

    let timestamp = chrono::Utc::now().timestamp_millis();
    let staging_dir = release_dir.join(format!(".code-manager-staging-{}", timestamp));
    if let Err(e) = std::fs::create_dir_all(&staging_dir) {
        return update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("创建下载暂存目录失败: {}", e),
        );
    }

    let staged_exe = staging_dir.join(&asset.name);
    let expected_sha256 = target_release
        .body
        .as_deref()
        .and_then(|b| extract_sha256_for_asset(b, &asset.name));

    info!(
        "开始下载更新: 版本={}, 资产={}, URL={}, 暂存路径={:?}, 预期SHA256={:?}",
        target_tag, asset.name, asset.browser_download_url, staged_exe, expected_sha256
    );

    if let Err(e) = download_file_with_hash(
        &asset.browser_download_url,
        &staged_exe,
        expected_sha256.as_deref(),
        proxy.as_deref(),
    )
    .await
    {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return update_error_response(
            StatusCode::BAD_GATEWAY,
            format!("下载并校验更新包失败: {}", e),
        );
    }

    let current_pid = std::process::id();
    let bat_path = release_dir.join(format!(".code-manager-update-{}.bat", timestamp));
    let backup_exe = release_dir.join(format!(".code-manager-old-{}.exe", timestamp));
    let bat_content = build_update_batch_script(
        &current_exe,
        &staged_exe,
        &staging_dir,
        &release_dir,
        &backup_exe,
        current_pid,
    );

    if let Err(e) = std::fs::write(&bat_path, bat_content) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        return update_error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入更新批处理脚本失败: {}", e),
        );
    }

    if let Err(e) = spawn_foreground_update_cmd(&bat_path, &release_dir) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        let _ = std::fs::remove_file(&bat_path);
        return update_error_response(StatusCode::INTERNAL_SERVER_ERROR, e);
    }

    // 留出短窗口让 HTTP 响应返回前端，再触发主程序安全退出（Gortex daemon 与其他工具保持独立运行）
    let sender = state.shutdown_sender.clone();
    tokio::spawn(async move {
        tokio::time::sleep(tokio::time::Duration::from_millis(250)).await;
        let _ = sender.send(());
    });

    (
        StatusCode::OK,
        Json(json!({
            "accepted": true,
            "success": true,
            "target_version": target_tag,
            "message": format!("code-Manager {} 已下载并通过校验，正在通过更新窗口替换并重启...", target_tag)
        })),
    )
}

pub async fn exit_app(State(state): State<AppState>) -> impl IntoResponse {
    let path = state.config.read().await.llmtrim_path.clone();
    let status = crate::tools::llmtrim::router::llmtrim_status_data(&state, &path);
    let mut warnings = Vec::new();
    if status.installed || status.running || status.tray_running || status.desired_running || status.route_selected {
        if let Err(err) = crate::tools::llmtrim::router::stop_managed_llmtrim(&state).await {
            warnings.push(format!("停止 llmtrim 失败: {}", err));
        }
    }
    let sender = state.shutdown_sender.clone();
    tokio::spawn(async move {
        // 独立守护模式：主程序退出时不停止或杀死 Gortex daemon，保持后台常驻
        tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
        let _ = sender.send(());
    });

    (
        StatusCode::OK,
        Json(json!({
            "completed": true,
            "clean": warnings.is_empty(),
            "message": "正在退出程序...",
            "success": true,
            "warnings": warnings
        })),
    )
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/application/identity", get(identity))
        .route("/api/application/releases", get(releases))
        .route("/api/application/update", post(update))
        .route("/api/application/exit", post(exit_app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compare_versions() {
        assert_eq!(compare_versions("v1.0.16", "v1.0.15"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.15", "v1.0.16"), Ordering::Less);
        assert_eq!(compare_versions("v1.0.16", "v1.0.16"), Ordering::Equal);
        assert_eq!(compare_versions("v1.0.16", "1.0.16"), Ordering::Equal);
        assert_eq!(compare_versions("v1.0.4", "v1.0.16"), Ordering::Less);
        assert_eq!(compare_versions("v1.0.16", "v1.0.4"), Ordering::Greater);
        assert_eq!(compare_versions("v1.0.16-beta", "v1.0.16"), Ordering::Less);
        assert_eq!(compare_versions("v1.0.16", "v1.0.16-beta"), Ordering::Greater);
    }

    #[test]
    fn test_extract_sha256() {
        let body = r#"
v1.0.16 release. Windows executable included.
SHA-256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
code-Manager-rust.exe
        "#;
        let hash = extract_sha256_for_asset(body, "code-Manager-rust.exe");
        assert_eq!(hash, Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string()));
    }

    #[test]
    fn test_build_update_batch_script_only_kills_target_pid_and_uses_staging_dir() {
        let release_dir = Path::new(r"C:\Tools\code-Manager");
        let target_exe = release_dir.join("code-Manager-rust.exe");
        let staging_dir = release_dir.join(".code-manager-staging-123");
        let staged_exe = staging_dir.join("code-Manager-rust.exe");
        let backup_exe = release_dir.join(".code-manager-old-123.exe");

        let script = build_update_batch_script(
            &target_exe,
            &staged_exe,
            &staging_dir,
            release_dir,
            &backup_exe,
            4242,
        );

        assert!(script.contains("chcp 65001 >nul"));
        assert!(script.contains(r#"set "TARGET_PID=4242""#));
        assert!(script.contains("taskkill /F /PID %TARGET_PID%"));
        assert!(script.contains(r#"del /f /q "%TARGET%""#));
        assert!(script.contains(r#"move /y "%TARGET%" "%BACKUP%""#));
        assert!(script.contains(r#"copy /y "%STAGED%" "%TARGET%""#));
        assert!(script.contains(r#"start "" /D "%TARGET_DIR%" "%TARGET%""#));
        assert!(script.contains("timeout /t 3 /nobreak"));
        assert!(script.contains(r".code-manager-staging-123\code-Manager-rust.exe"));

        let lower = script.to_ascii_lowercase();
        assert!(!lower.contains("/im code-manager-rust.exe"));
        assert!(!lower.contains("/im code-manager.exe"));
        assert!(!lower.contains("rtk.exe"));
        assert!(!lower.contains("snip.exe"));
        assert!(!lower.contains("gortex"));
    }

    #[test]
    fn test_cleanup_stale_update_artifacts_removes_old_files_and_dirs() {
        let dir = std::env::temp_dir().join(format!(
            "cm_update_cleanup_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(1)
        ));
        let staging = dir.join(".code-manager-staging-100");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("code-Manager-rust.exe"), b"MZ").unwrap();
        std::fs::write(dir.join(".code-manager-update-100.bat"), b"@echo off").unwrap();
        std::fs::write(dir.join(".code-manager-old-100.exe"), b"MZ").unwrap();
        std::fs::write(dir.join("keep.txt"), b"ok").unwrap();

        cleanup_stale_update_artifacts(&dir);

        assert!(!staging.exists());
        assert!(!dir.join(".code-manager-update-100.bat").exists());
        assert!(!dir.join(".code-manager-old-100.exe").exists());
        assert!(dir.join("keep.txt").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
