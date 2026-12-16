#[derive(Debug, Clone)]
pub struct ProcessInfo {
    pub id: u32,
    pub name: String,
}

pub fn new_silent_command<S: AsRef<std::ffi::OsStr>>(program: S) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    cmd
}

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

type ProcessCacheEntry = (Instant, Vec<(String, u32)>);

static PROCESS_CACHE: Mutex<Option<ProcessCacheEntry>> = Mutex::new(None);

pub fn invalidate_process_cache() {
    if let Ok(mut guard) = PROCESS_CACHE.lock() {
        *guard = None;
    }
}

fn fetch_all_processes_snapshot() -> Vec<(String, u32)> {
    let mut list = Vec::new();
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };

        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
            return list;
        }

        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;

        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                list.push((exe_name, entry.th32ProcessID));

                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }

        CloseHandle(snapshot);
    }
    list
}

pub fn get_running_processes_cached() -> Vec<(String, u32)> {
    let now = Instant::now();
    if let Ok(guard) = PROCESS_CACHE.lock() {
        if let Some((ts, ref list)) = *guard {
            if now.duration_since(ts) < Duration::from_millis(1500) {
                return list.clone();
            }
        }
    }

    let list = fetch_all_processes_snapshot();
    if let Ok(mut guard) = PROCESS_CACHE.lock() {
        *guard = Some((now, list.clone()));
    }
    list
}

fn matches_process_name(exe_name: &str, target: &str) -> bool {
    if exe_name.eq_ignore_ascii_case(target) {
        return true;
    }
    if let Some(target_base) = target.strip_suffix(".exe") {
        if exe_name.eq_ignore_ascii_case(target_base) {
            return true;
        }
    } else {
        let with_exe = format!("{}.exe", target);
        if exe_name.eq_ignore_ascii_case(&with_exe) {
            return true;
        }
    }
    false
}

pub fn is_process_running(name: &str) -> bool {
    find_process_id(name).is_some()
}

pub fn find_process_id(name: &str) -> Option<u32> {
    let list = get_running_processes_cached();
    for (exe_name, pid) in list {
        if matches_process_name(&exe_name, name) {
            return Some(pid);
        }
    }
    None
}

pub fn find_all_process_ids(name: &str) -> Vec<u32> {
    let list = get_running_processes_cached();
    let mut pids = Vec::new();
    for (exe_name, pid) in list {
        if matches_process_name(&exe_name, name) {
            pids.push(pid);
        }
    }
    pids
}

/// Resolve a process image path without invoking a shell.  LLMTrim startup
/// adoption uses this to distinguish a running, user-managed executable from
/// an unrelated process with the same file name.
pub fn executable_path_for_pid(pid: u32) -> Option<PathBuf> {
    if pid == 0 {
        return None;
    }

    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32768];
        let mut length = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) != 0;
        CloseHandle(handle);
        if !ok || length == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(
            &buffer[..length as usize],
        )))
    }

    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

        const SYNCHRONIZE: u32 = 0x00100000;
        const WAIT_TIMEOUT: u32 = 0x00000102;

        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let wait_res = WaitForSingleObject(handle, 0);
        CloseHandle(handle);
        wait_res == WAIT_TIMEOUT
    }
    #[cfg(not(target_os = "windows"))]
    false
}

pub fn wait_for_process_exit(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};

        const SYNCHRONIZE: u32 = 0x00100000;
        const INFINITE: u32 = 0xFFFFFFFF;

        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if !handle.is_null() {
            WaitForSingleObject(handle, INFINITE);
            CloseHandle(handle);
        }
    }
}

pub fn kill_process_by_pid(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        // 1. 先使用 Win32 API 立即请求终止目标进程
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, TerminateProcess, PROCESS_TERMINATE,
            };

            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !handle.is_null() {
                let _ = TerminateProcess(handle, 1);
                CloseHandle(handle);
            }
        }

        // 2. 结合 taskkill.exe /PID <pid> /T /F 强制清理所有子进程树
        let _ = new_silent_command("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output();

        // 3. 等待并确认进程已彻底销毁（最多 500ms）
        for _ in 0..10 {
            if !is_pid_alive(pid) {
                invalidate_process_cache();
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    let dead = !is_pid_alive(pid);
    if dead {
        invalidate_process_cache();
    }
    dead
}

pub fn kill_process_by_name(name: &str) -> bool {
    let mut any_killed = false;
    let exe_name = if name.ends_with(".exe") {
        name.to_string()
    } else {
        format!("{}.exe", name)
    };

    // 1. 先使用 taskkill.exe /F /IM <name.exe> /T 强力杀掉进程树（覆盖其他方式启动的脱钩/多实例进程）
    #[cfg(target_os = "windows")]
    {
        let output = new_silent_command("taskkill.exe")
            .args(["/F", "/IM", &exe_name, "/T"])
            .output();
        if let Ok(out) = output {
            if out.status.success() {
                any_killed = true;
            }
        }
    }

    // 2. 强制刷新快照后遍历 Toolhelp32 中所有匹配的 PID，使用 Win32 API TerminateProcess 再次逐个确认强杀
    invalidate_process_cache();
    let pids = find_all_process_ids(name);
    for pid in pids {
        if kill_process_by_pid(pid) {
            any_killed = true;
        }
    }

    invalidate_process_cache();
    any_killed
}

pub fn kill_all_processes_by_name(name: &str) -> bool {
    kill_process_by_name(name)
}

/// 拆分 Windows 命令行参数（支持双引号包裹）
fn split_windows_command_args(command_line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;

    for ch in command_line.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            c => {
                current.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

/// 判断进程命令行是否为 gortex-bridge 子进程（与 main.rs 分流规则一致）
pub fn command_line_is_gortex_bridge(command_line: &str) -> bool {
    let args = split_windows_command_args(command_line);
    args.iter().skip(1).any(|arg| arg == "gortex-bridge")
}

/// 判断给定 PID 是否应作为主网关实例被停止：
/// 当前进程自身必杀；其余同路径进程仅在明确确认命令行不含 gortex-bridge 时才纳入
pub fn should_kill_gateway_pid(pid: u32, current_pid: u32, command_line: Option<&str>) -> bool {
    if pid == current_pid {
        return true;
    }
    let Some(cmd) = command_line.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    !command_line_is_gortex_bridge(cmd)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GortexProcessKind {
    Daemon,
    McpClient,
    ShortCli,
    Unknown,
}

/// 跨进程区分 gortex.exe 进程角色：常驻 daemon、MCP 客户端、短寿命 CLI 子命令或未知
pub fn classify_gortex_command_line(command_line: &str) -> GortexProcessKind {
    let args = split_windows_command_args(command_line);
    if args.len() <= 1 {
        return GortexProcessKind::Unknown;
    }
    let rest = &args[1..];
    if rest.iter().any(|a| matches!(a.as_str(), "--help" | "-h" | "--version")) {
        return GortexProcessKind::ShortCli;
    }
    let mut sub_iter = rest
        .iter()
        .enumerate()
        .filter(|(_, a)| !a.starts_with('-') && !a.contains('\\') && !a.contains('/'));
    match sub_iter.next() {
        Some((idx, first)) if first.eq_ignore_ascii_case("daemon") => {
            match rest[idx + 1..]
                .iter()
                .find(|a| !a.starts_with('-'))
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("start" | "run") => GortexProcessKind::Daemon,
                Some("status" | "stop" | "reload" | "logs") => GortexProcessKind::ShortCli,
                _ => GortexProcessKind::Unknown,
            }
        }
        Some((_, first)) if first.eq_ignore_ascii_case("mcp") => GortexProcessKind::McpClient,
        Some((_, first))
            if matches!(
                first.to_ascii_lowercase().as_str(),
                "track" | "untrack" | "repos" | "version" | "doctor" | "status" | "forget" | "prune" | "help"
            ) =>
        {
            GortexProcessKind::ShortCli
        }
        _ => GortexProcessKind::Unknown,
    }
}

#[cfg(target_os = "windows")]
fn query_win32_process_command_lines(filter: &str) -> std::collections::HashMap<u32, String> {
    let mut map = std::collections::HashMap::new();
    let ps_script = format!(
        "Get-CimInstance Win32_Process -Filter \"{}\" -ErrorAction SilentlyContinue | ForEach-Object {{ [PSCustomObject]@{{ ProcessId = $_.ProcessId; CommandLine = [string]$_.CommandLine }} }} | ConvertTo-Json -Compress",
        filter
    );
    let encoded = crate::common::windows::encode_powershell_base64(&ps_script);
    let Ok(output) = new_silent_command("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-EncodedCommand",
            &encoded,
        ])
        .output()
    else {
        return map;
    };

    if !output.status.success() {
        return map;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return map;
    }

    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return map;
    };
    let items = match val {
        serde_json::Value::Array(arr) => arr,
        obj @ serde_json::Value::Object(_) => vec![obj],
        _ => Vec::new(),
    };
    for item in items {
        if let Some(pid) = item.get("ProcessId").and_then(|v| v.as_u64()).map(|v| v as u32) {
            let cmd = item
                .get("CommandLine")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            map.insert(pid, cmd);
        }
    }
    map
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn query_command_lines_for_pids(_pids: &[u32]) -> std::collections::HashMap<u32, String> {
    std::collections::HashMap::new()
}

#[cfg(target_os = "windows")]
pub(crate) fn query_command_lines_for_pids(pids: &[u32]) -> std::collections::HashMap<u32, String> {
    if pids.is_empty() {
        return std::collections::HashMap::new();
    }
    let filter = pids
        .iter()
        .map(|p| format!("ProcessId={}", p))
        .collect::<Vec<_>>()
        .join(" OR ");
    query_win32_process_command_lines(&filter)
}

/// 查找系统内所有正在运行的 `gortex-bridge` 桥接子进程 PID（排除当前主进程自身，不限制可执行文件路径或来源项目）
pub fn find_all_gortex_bridge_pids() -> Vec<u32> {
    let current_pid = std::process::id();
    let mut result = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let cmd_map = query_win32_process_command_lines("CommandLine LIKE '%gortex-bridge%'");
        for (pid, cmd) in cmd_map {
            if pid == 0 || pid == current_pid || !is_pid_alive(pid) {
                continue;
            }
            // 必须确认命令行参数包含独立的 `gortex-bridge` 子命令，避免目录名碰巧包含该字符串时误杀其他进程
            if command_line_is_gortex_bridge(&cmd) && !result.contains(&pid) {
                result.push(pid);
            }
        }
    }
    result
}

/// 收集与当前 exe 同路径且非 gortex-bridge 的所有主网关 PID（至少包含当前进程 PID）
pub fn collect_non_bridge_pids_for_exe(target_exe: &std::path::Path) -> Vec<u32> {
    let current_pid = std::process::id();
    let mut result = vec![current_pid];

    #[cfg(target_os = "windows")]
    {
        let Some(exe_name) = target_exe.file_name().and_then(|n| n.to_str()) else {
            return result;
        };
        let target_clean =
            crate::common::windows::clean_path_str(&target_exe.to_string_lossy()).to_lowercase();

        invalidate_process_cache();
        let same_path_others: Vec<u32> = find_all_process_ids(exe_name)
            .into_iter()
            .filter(|&pid| pid != current_pid)
            .filter(|&pid| {
                executable_path_for_pid(pid)
                    .map(|p| {
                        crate::common::windows::clean_path_str(&p.to_string_lossy()).to_lowercase()
                            == target_clean
                    })
                    .unwrap_or(false)
            })
            .collect();

        if !same_path_others.is_empty() {
            let cmd_map = query_command_lines_for_pids(&same_path_others);
            for pid in same_path_others {
                let cmd = cmd_map.get(&pid).map(String::as_str);
                if should_kill_gateway_pid(pid, current_pid, cmd) && !result.contains(&pid) {
                    result.push(pid);
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    let _ = target_exe;

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_process_explorer() {
        #[cfg(target_os = "windows")]
        {
            let running = is_process_running("explorer.exe");
            assert!(running, "explorer.exe should be running on Windows");
            let pid = find_process_id("explorer.exe");
            assert!(pid.is_some(), "explorer.exe should have a valid PID");
            assert!(pid.unwrap() > 0);

            assert!(!is_process_running("non_existent_process_1234567.exe"));
            assert_eq!(find_process_id("non_existent_process_1234567.exe"), None);
            assert!(!is_pid_alive(99999999));
        }
    }

    #[test]
    fn test_spawn_and_kill_process() {
        #[cfg(target_os = "windows")]
        {
            let mut cmd = std::process::Command::new("powershell.exe");
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-Command",
                "Start-Sleep -Seconds 60",
            ]);
            if let Ok(child) = cmd.spawn() {
                let pid = child.id();
                assert!(is_pid_alive(pid), "Process should be alive after spawn");
                let killed = kill_process_by_pid(pid);
                assert!(killed, "kill_process_by_pid should return true");
                assert!(!is_pid_alive(pid), "Process should not be alive after kill");
            }
        }
    }

    #[test]
    fn test_command_line_is_gortex_bridge_and_pid_filtering() {
        assert!(command_line_is_gortex_bridge(
            r#""C:\Tools\code-Manager-rust.exe" gortex-bridge --gortex "C:\Tools\Gortex\gortex.exe" --agent codex"#
        ));
        assert!(command_line_is_gortex_bridge(
            r#"C:\gortex-bridge\code-Manager-rust.exe gortex-bridge --agent default"#
        ));
        // 仅路径名含 gortex-bridge 但实际非桥接子命令，不应误判为桥接
        assert!(!command_line_is_gortex_bridge(
            r#""C:\gortex-bridge\code-Manager-rust.exe" --background"#
        ));
        assert!(!command_line_is_gortex_bridge(
            r#""C:\Tools\code-Manager-rust.exe""#
        ));

        assert!(should_kill_gateway_pid(100, 100, None));
        assert!(!should_kill_gateway_pid(200, 100, None));
        assert!(!should_kill_gateway_pid(200, 100, Some("")));
        assert!(!should_kill_gateway_pid(
            200,
            100,
            Some(r#""C:\Tools\code-Manager-rust.exe" gortex-bridge"#)
        ));
        assert!(should_kill_gateway_pid(
            200,
            100,
            Some(r#""C:\Tools\code-Manager-rust.exe" --background"#)
        ));
    }

    #[test]
    fn test_classify_gortex_command_line_roles() {
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" daemon start --detach"#),
            GortexProcessKind::Daemon
        );
        assert_eq!(
            classify_gortex_command_line(r#"C:\Gortex\gortex.exe daemon run"#),
            GortexProcessKind::Daemon
        );
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" mcp"#),
            GortexProcessKind::McpClient
        );
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" track "E:\repo\foo""#),
            GortexProcessKind::ShortCli
        );
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" daemon status --format json"#),
            GortexProcessKind::ShortCli
        );
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" repos --json"#),
            GortexProcessKind::ShortCli
        );
        assert_eq!(
            classify_gortex_command_line(r#""C:\EXEXX\Gortex\bin\gortex.exe" version"#),
            GortexProcessKind::ShortCli
        );
        assert_eq!(classify_gortex_command_line(""), GortexProcessKind::Unknown);
    }
}
