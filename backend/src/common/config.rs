use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static APP_CONFIG_FILE_LOCK: Mutex<()> = Mutex::new(());

pub fn app_config_file_lock() -> &'static Mutex<()> {
    &APP_CONFIG_FILE_LOCK
}

fn parse_yaml_switch_bool(val: &serde_yaml::Value) -> bool {
    match val {
        serde_yaml::Value::Bool(b) => *b,
        serde_yaml::Value::Number(n) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        serde_yaml::Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        }
        _ => false,
    }
}

fn deserialize_gortex_mcp_enabled<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: Deserializer<'de>,
{
    let val = serde_yaml::Value::deserialize(deserializer)?;
    Ok(if parse_yaml_switch_bool(&val) { 1 } else { 0 })
}

fn deserialize_gortex_switch_map<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<BTreeMap<String, serde_yaml::Value>>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    if let Some(map) = raw {
        for (k, v) in map {
            let key = k.trim().to_string();
            if !key.is_empty() {
                out.insert(key, parse_yaml_switch_bool(&v));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_listen_address")]
    pub listen_address: String,
    #[serde(default = "default_upstream_base_url")]
    pub upstream_base_url: String,
    #[serde(default = "default_upstream_api_key")]
    pub upstream_api_key: String,
    #[serde(default)]
    pub outbound_proxy: String,
    #[serde(default)]
    pub llmtrim_path: String,
    #[serde(default)]
    pub local_api_key: String,
    #[serde(default = "default_true")]
    pub upstream_websocket_enabled: bool,
    #[serde(default)]
    pub startup_enabled: bool,
    #[serde(default)]
    pub background_start: bool,
    #[serde(default)]
    pub retry_enabled: bool,
    #[serde(default = "default_retry_count")]
    pub retry_count: String,
    #[serde(default = "default_retry_interval")]
    pub retry_interval_seconds: String,
    #[serde(default = "default_retry_status_codes")]
    pub retry_status_codes: String,
    #[serde(default, deserialize_with = "deserialize_gortex_mcp_enabled")]
    pub gortex_mcp_enabled: u8,
    #[serde(default)]
    pub gortex_tracked_projects: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_gortex_switch_map")]
    pub gortex_platform_switches: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "deserialize_gortex_switch_map")]
    pub gortex_project_mcp_switches: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "deserialize_gortex_switch_map")]
    pub gortex_prompt_doc_switches: BTreeMap<String, bool>,
    /// Prompt language for all Gortex documents, platform blocks, and bridge text.
    /// `en` is the first-run default; localized filenames are resolved from stable IDs.
    #[serde(default = "default_gortex_prompt_language")]
    pub gortex_prompt_language: String,
}

pub const UPSTREAM_API_KEY_PLACEHOLDER: &str = "PUT_YOUR_UPSTREAM_API_KEY_HERE";

fn default_listen_address() -> String {
    "127.0.0.1:7788".to_string()
}

fn default_upstream_base_url() -> String {
    "https://your-api.example.com".to_string()
}

fn default_upstream_api_key() -> String {
    UPSTREAM_API_KEY_PLACEHOLDER.to_string()
}

fn default_true() -> bool {
    true
}

fn default_retry_count() -> String {
    "5".to_string()
}

fn default_retry_interval() -> String {
    "1".to_string()
}

fn default_retry_status_codes() -> String {
    "100-199,300-399,401-407,409-499,500-503,505-523,525-599".to_string()
}

fn default_gortex_prompt_language() -> String {
    "en".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            listen_address: default_listen_address(),
            upstream_base_url: default_upstream_base_url(),
            upstream_api_key: default_upstream_api_key(),
            outbound_proxy: String::new(),
            llmtrim_path: String::new(),
            local_api_key: String::new(),
            upstream_websocket_enabled: true,
            startup_enabled: false,
            background_start: false,
            retry_enabled: false,
            retry_count: default_retry_count(),
            retry_interval_seconds: default_retry_interval(),
            retry_status_codes: default_retry_status_codes(),
            gortex_mcp_enabled: 0,
            gortex_tracked_projects: Vec::new(),
            gortex_platform_switches: BTreeMap::new(),
            gortex_project_mcp_switches: BTreeMap::new(),
            gortex_prompt_doc_switches: BTreeMap::new(),
            gortex_prompt_language: default_gortex_prompt_language(),
        }
    }
}

pub fn runtime_exe_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        let clean = crate::common::windows::strip_windows_verbatim_prefix(&exe);
        if let Some(parent) = clean.parent() {
            return parent.to_path_buf();
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// 返回主程序同级目录下的临时下载/解压目录 `<exe所在目录>/temp`
pub fn runtime_temp_dir() -> PathBuf {
    runtime_exe_dir().join("temp")
}

pub fn runtime_config_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            return parent.join("config");
        }
    }
    PathBuf::from("config")
}

pub fn default_config_path() -> PathBuf {
    runtime_config_dir().join("config.yaml")
}

pub fn normalize_upstream_api_key(raw: &str) -> String {
    let mut value = raw.trim();
    for (open, close) in [("\"", "\""), ("'", "'"), ("<", ">")] {
        if let Some(inner) = value
            .strip_prefix(open)
            .and_then(|candidate| candidate.strip_suffix(close))
        {
            value = inner.trim();
            break;
        }
    }
    value.to_string()
}

pub fn is_upstream_placeholder(key: &str) -> bool {
    let normalized = normalize_upstream_api_key(key);
    normalized.is_empty() || normalized.eq_ignore_ascii_case(UPSTREAM_API_KEY_PLACEHOLDER)
}

/// 规范化并解析状态码规则（对齐 Go 版 normalizeRetryStatusCodes）
/// 支持 "100-199,300-399,401-407,409-499,500-503,505-523,525-599" 或单个 "429"
/// 自动去除空格、过滤非数字/超界(100~599)无效范围、升序排序并合并重叠区间
pub fn normalize_retry_status_codes(raw: &str) -> (String, Vec<(u16, u16)>) {
    let cleaned: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return (String::new(), Vec::new());
    }

    let mut ranges: Vec<(u16, u16)> = Vec::new();
    for token in cleaned.split(',') {
        if token.is_empty() {
            continue;
        }
        let parts: Vec<&str> = token.split('-').collect();
        if parts.is_empty() || parts.len() > 2 {
            continue;
        }
        let start = match parts[0].parse::<u16>() {
            Ok(s) if (100..=599).contains(&s) => s,
            _ => continue,
        };
        let end = if parts.len() == 2 {
            match parts[1].parse::<u16>() {
                Ok(e) if (100..=599).contains(&e) && start <= e => e,
                _ => continue,
            }
        } else {
            start
        };
        ranges.push((start, end));
    }

    if ranges.is_empty() {
        return (String::new(), Vec::new());
    }

    // 排序
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    // 合并重叠或相邻区间
    let mut merged: Vec<(u16, u16)> = Vec::with_capacity(ranges.len());
    for curr in ranges {
        if let Some(prev) = merged.last_mut() {
            if curr.0 <= prev.1 + 1 {
                if curr.1 > prev.1 {
                    prev.1 = curr.1;
                }
                continue;
            }
        }
        merged.push(curr);
    }

    // 格式化输出规范化字符串
    let formatted = merged
        .iter()
        .map(|&(s, e)| {
            if s == e {
                s.to_string()
            } else {
                format!("{}-{}", s, e)
            }
        })
        .collect::<Vec<_>>()
        .join(",");

    (formatted, merged)
}

/// 严格校验监听地址（对齐 Go 版 validateListenAddress）
/// 要求必须为合法的 IPv4:端口（如 127.0.0.1:7788、0.0.0.0:7788）或 [IPv6]:端口（如 [::]:7788、[::1]:7788）
/// 端口必须在 1..=65535，禁止使用主机名（如 localhost:7788）
pub fn validate_listen_address(raw: &str) -> Result<SocketAddr, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("监听地址不能为空".to_string());
    }

    let socket_addr: SocketAddr = trimmed.parse().map_err(|_| {
        if trimmed.contains("localhost") {
            "监听地址不能使用主机名 localhost，请使用 127.0.0.1 或 0.0.0.0".to_string()
        } else if !trimmed.contains(':') {
            "监听地址缺少端口号，格式应为 IP:端口（例如 127.0.0.1:7788）".to_string()
        } else if trimmed.contains(':') && !trimmed.starts_with('[') && trimmed.matches(':').count() > 1 {
            "IPv6 地址必须使用 [IPv6]:端口 格式（例如 [::]:7788 或 [::1]:7788）".to_string()
        } else {
            "监听地址格式无效，必须为 IPv4:端口（如 127.0.0.1:7788）或 [IPv6]:端口（如 [::]:7788），端口范围 1-65535".to_string()
        }
    })?;

    if socket_addr.port() == 0 {
        return Err("监听地址端口号不能为 0，有效范围为 1-65535".to_string());
    }

    Ok(socket_addr)
}

fn normalize_project_switch_compare_key(raw: &str) -> String {
    crate::common::windows::clean_path_str(raw)
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

impl AppConfig {
    pub fn is_gortex_mcp_enabled(&self) -> bool {
        self.gortex_mcp_enabled != 0
    }

    pub fn is_platform_mcp_enabled(&self, agent: &str) -> bool {
        let key = agent.trim().to_ascii_lowercase();
        self.gortex_platform_switches.get(&key).copied().unwrap_or(false)
    }

    pub fn set_platform_mcp_enabled(&mut self, agent: &str, enabled: bool) {
        let key = agent.trim().to_ascii_lowercase();
        if !key.is_empty() {
            self.gortex_platform_switches.insert(key, enabled);
        }
    }

    pub fn has_project_mcp_switch_entry(&self, project_path: &str) -> bool {
        let target = normalize_project_switch_compare_key(project_path);
        if target.is_empty() {
            return false;
        }
        self.gortex_project_mcp_switches
            .keys()
            .any(|k| normalize_project_switch_compare_key(k) == target)
    }

    pub fn is_project_mcp_enabled(&self, project_path: &str) -> bool {
        let target = normalize_project_switch_compare_key(project_path);
        if target.is_empty() {
            return false;
        }
        self.gortex_project_mcp_switches
            .iter()
            .find(|(k, _)| normalize_project_switch_compare_key(k) == target)
            .map(|(_, &v)| v)
            .unwrap_or(false)
    }

    pub fn set_project_mcp_enabled(&mut self, project_path: &str, enabled: bool) {
        let clean = crate::common::windows::clean_path_str(project_path);
        let target = normalize_project_switch_compare_key(&clean);
        if target.is_empty() {
            return;
        }
        self.gortex_project_mcp_switches
            .retain(|k, _| normalize_project_switch_compare_key(k) != target);
        self.gortex_project_mcp_switches.insert(clean, enabled);
    }

    pub fn remove_project_mcp_switch(&mut self, project_path: &str) {
        let target = normalize_project_switch_compare_key(project_path);
        if target.is_empty() {
            return;
        }
        self.gortex_project_mcp_switches
            .retain(|k, _| normalize_project_switch_compare_key(k) != target);
    }

    pub fn is_prompt_doc_enabled(&self, doc_name: &str) -> bool {
        let target = doc_name.trim().to_ascii_lowercase();
        if target.is_empty() {
            return false;
        }
        self.gortex_prompt_doc_switches
            .iter()
            .find(|(k, _)| k.trim().to_ascii_lowercase() == target)
            .map(|(_, &v)| v)
            .unwrap_or(true)
    }

    pub fn set_prompt_doc_enabled(&mut self, doc_name: &str, enabled: bool) {
        let trimmed = doc_name.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let target = trimmed.to_ascii_lowercase();
        self.gortex_prompt_doc_switches
            .retain(|k, _| k.trim().to_ascii_lowercase() != target);
        self.gortex_prompt_doc_switches.insert(trimmed, enabled);
    }

    pub fn copy_gortex_fields_from(&mut self, other: &AppConfig) {
        self.gortex_mcp_enabled = other.gortex_mcp_enabled;
        self.gortex_tracked_projects = other.gortex_tracked_projects.clone();
        self.gortex_platform_switches = other.gortex_platform_switches.clone();
        self.gortex_project_mcp_switches = other.gortex_project_mcp_switches.clone();
        self.gortex_prompt_doc_switches = other.gortex_prompt_doc_switches.clone();
        self.gortex_prompt_language = other.gortex_prompt_language.clone();
    }

    pub fn has_any_patrol_target(&self) -> bool {
        self.gortex_platform_switches.values().any(|&v| v)
            || self.gortex_project_mcp_switches.values().any(|&v| v)
    }

    pub fn normalize_gortex_switches(&mut self) {
        let mut norm_platforms = BTreeMap::new();
        for (k, v) in std::mem::take(&mut self.gortex_platform_switches) {
            let key = k.trim().to_ascii_lowercase();
            if !key.is_empty() {
                norm_platforms.insert(key, v);
            }
        }
        self.gortex_platform_switches = norm_platforms;

        let mut norm_projects: BTreeMap<String, bool> = BTreeMap::new();
        let mut seen_compare: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (k, v) in std::mem::take(&mut self.gortex_project_mcp_switches) {
            let clean = crate::common::windows::clean_path_str(&k);
            let cmp_key = normalize_project_switch_compare_key(&clean);
            if cmp_key.is_empty() {
                continue;
            }
            if let Some(prev_key) = seen_compare.get(&cmp_key) {
                let prev_val = norm_projects.remove(prev_key).unwrap_or(false);
                norm_projects.insert(clean.clone(), prev_val || v);
            } else {
                norm_projects.insert(clean.clone(), v);
            }
            seen_compare.insert(cmp_key, clean);
        }
        self.gortex_project_mcp_switches = norm_projects;

        let mut norm_prompt_docs: BTreeMap<String, bool> = BTreeMap::new();
        let mut seen_docs: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (k, v) in std::mem::take(&mut self.gortex_prompt_doc_switches) {
            let trimmed = k.trim().to_string();
            if trimmed.is_empty() {
                continue;
            }
            let cmp = trimmed.to_ascii_lowercase();
            if let Some(prev_key) = seen_docs.remove(&cmp) {
                norm_prompt_docs.remove(&prev_key);
            }
            seen_docs.insert(cmp, trimmed.clone());
            norm_prompt_docs.insert(trimmed, v);
        }
        self.gortex_prompt_doc_switches = norm_prompt_docs;

        let language = self.gortex_prompt_language.trim().to_ascii_lowercase();
        self.gortex_prompt_language = if matches!(language.as_str(), "zh" | "cn" | "中文" | "chinese") {
            "zh".to_string()
        } else {
            "en".to_string()
        };
    }

    pub fn load_or_default<P: AsRef<Path>>(path: P) -> Self {
        let p = path.as_ref();
        if let Ok(content) = std::fs::read_to_string(p) {
            if let Ok(mut cfg) = serde_yaml::from_str::<AppConfig>(&content) {
                cfg.upstream_api_key = normalize_upstream_api_key(&cfg.upstream_api_key);
                cfg.gortex_mcp_enabled = if cfg.gortex_mcp_enabled != 0 { 1 } else { 0 };
                cfg.normalize_gortex_switches();
                return cfg;
            }
        }
        let default_cfg = Self::default();
        let _ = default_cfg.save(p);
        default_cfg
    }

    pub fn save<P: AsRef<Path>>(&self, path: P) -> std::io::Result<()> {
        let p = path.as_ref();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let serialized = serde_yaml::to_string(self)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        std::fs::write(p, serialized)
    }
}

pub fn update_app_config_file<F>(path: &Path, mutator: F) -> Result<AppConfig, String>
where
    F: FnOnce(&mut AppConfig),
{
    let _guard = APP_CONFIG_FILE_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut cfg = if path.is_file() {
        let content =
            std::fs::read_to_string(path).map_err(|e| format!("读取 config.yaml 失败: {}", e))?;
        if content.trim().is_empty() {
            AppConfig::default()
        } else {
            serde_yaml::from_str::<AppConfig>(&content)
                .map_err(|e| format!("解析 config.yaml 失败: {}", e))?
        }
    } else {
        AppConfig::default()
    };
    cfg.upstream_api_key = normalize_upstream_api_key(&cfg.upstream_api_key);
    mutator(&mut cfg);
    cfg.gortex_mcp_enabled = if cfg.gortex_mcp_enabled != 0 { 1 } else { 0 };
    cfg.normalize_gortex_switches();
    cfg.save(path)
        .map_err(|e| format!("保存 config.yaml 失败: {}", e))?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_placeholder_check() {
        assert!(is_upstream_placeholder("PUT_YOUR_UPSTREAM_API_KEY_HERE"));
        assert!(is_upstream_placeholder("  PUT_YOUR_UPSTREAM_API_KEY_HERE  "));
        assert!(is_upstream_placeholder("\"PUT_YOUR_UPSTREAM_API_KEY_HERE\""));
        assert!(is_upstream_placeholder("<PUT_YOUR_UPSTREAM_API_KEY_HERE>"));
        assert!(is_upstream_placeholder(""));
        assert!(is_upstream_placeholder("   "));
        assert!(!is_upstream_placeholder("sk-real-api-key-123456"));
    }

    #[test]
    fn test_normalize_upstream_api_key() {
        assert_eq!(normalize_upstream_api_key("  abc123  "), "abc123");
        assert_eq!(normalize_upstream_api_key("\"  abc123  \""), "abc123");
        assert_eq!(normalize_upstream_api_key("'密钥-ключ'"), "密钥-ключ");
        assert_eq!(normalize_upstream_api_key("<密钥/🔐>"), "密钥/🔐");
        assert_eq!(normalize_upstream_api_key("ab c/123?"), "ab c/123?");
    }

    #[test]
    fn test_default_config() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.listen_address, "127.0.0.1:7788");
        assert_eq!(cfg.upstream_base_url, "https://your-api.example.com");
        assert!(is_upstream_placeholder(&cfg.upstream_api_key));
        assert!(cfg.upstream_websocket_enabled);
        assert!(!cfg.startup_enabled);
        assert!(!cfg.retry_enabled);
    }

    #[test]
    fn test_normalize_retry_status_codes() {
        let (formatted, ranges) = normalize_retry_status_codes("500-503, 502, 525-599, 429, abc, 700-800");
        assert_eq!(formatted, "429,500-503,525-599");
        assert_eq!(ranges, vec![(429, 429), (500, 503), (525, 599)]);

        let (formatted_adjacent, ranges_adjacent) = normalize_retry_status_codes("100-199, 200-299");
        assert_eq!(formatted_adjacent, "100-299");
        assert_eq!(ranges_adjacent, vec![(100, 299)]);

        let (empty_f, empty_r) = normalize_retry_status_codes("   ,invalid, 600-700");
        assert_eq!(empty_f, "");
        assert!(empty_r.is_empty());
    }

    #[test]
    fn test_validate_listen_address() {
        assert!(validate_listen_address("127.0.0.1:7788").is_ok());
        assert!(validate_listen_address("0.0.0.0:7788").is_ok());
        assert!(validate_listen_address("[::]:7788").is_ok());
        assert!(validate_listen_address("[::1]:7788").is_ok());
        assert!(validate_listen_address("  127.0.0.1:8080  ").is_ok());

        assert!(validate_listen_address("").is_err());
        assert!(validate_listen_address("   ").is_err());
        assert!(validate_listen_address("localhost:7788").is_err());
        assert!(validate_listen_address("127.0.0.1").is_err());
        assert!(validate_listen_address("127.0.0.1:0").is_err());
        assert!(validate_listen_address("127.0.0.1:99999").is_err());
        assert!(validate_listen_address("::1:7788").is_err());
    }

    #[test]
    fn test_app_config_gortex_switch_and_tracked_projects_roundtrip() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("app_cfg_gortex_{}_{}", std::process::id(), nonce));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.yaml");

        let cfg = AppConfig::default();
        assert_eq!(cfg.gortex_mcp_enabled, 0);
        assert!(!cfg.is_gortex_mcp_enabled());
        cfg.save(&cfg_path).unwrap();

        let updated = update_app_config_file(&cfg_path, |c| {
            c.gortex_mcp_enabled = 1;
            c.gortex_tracked_projects = vec![r"C:\repo\alpha".to_string()];
        })
        .unwrap();
        assert_eq!(updated.gortex_mcp_enabled, 1);
        assert!(updated.is_gortex_mcp_enabled());
        assert_eq!(updated.gortex_tracked_projects, vec![r"C:\repo\alpha".to_string()]);

        // Verify YAML accepts both numeric 1/0 and boolean true/false
        let raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(raw.contains("gortex_mcp_enabled: 1"));
        let bool_yaml = raw.replace("gortex_mcp_enabled: 1", "gortex_mcp_enabled: true");
        std::fs::write(&cfg_path, bool_yaml).unwrap();
        let reloaded = AppConfig::load_or_default(&cfg_path);
        assert_eq!(reloaded.gortex_mcp_enabled, 1);
        assert!(reloaded.is_gortex_mcp_enabled());

        // Per-platform and per-project switches persist independently in config.yaml
        let with_switches = update_app_config_file(&cfg_path, |c| {
            c.set_platform_mcp_enabled("codex", true);
            c.set_platform_mcp_enabled("cursor", false);
            c.set_project_mcp_enabled(r"C:\repo\alpha\", true);
            c.set_project_mcp_enabled(r"C:\repo\beta", false);
        })
        .unwrap();
        assert!(with_switches.is_platform_mcp_enabled("codex"));
        assert!(!with_switches.is_platform_mcp_enabled("cursor"));
        assert!(with_switches.is_project_mcp_enabled(r"c:/repo/alpha"));
        assert!(!with_switches.is_project_mcp_enabled(r"C:\repo\beta"));
        assert!(with_switches.has_any_patrol_target());

        assert!(with_switches.is_prompt_doc_enabled("read.md"));
        let with_doc_switches = update_app_config_file(&cfg_path, |c| {
            c.set_prompt_doc_enabled("read.md", false);
            c.set_prompt_doc_enabled("search.md", true);
        })
        .unwrap();
        assert!(!with_doc_switches.is_prompt_doc_enabled("READ.md"));
        assert!(with_doc_switches.is_prompt_doc_enabled("search.md"));
        assert!(with_doc_switches.is_prompt_doc_enabled("edit.md"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
