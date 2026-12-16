use std::path::Path;

#[cfg(target_os = "windows")]
use winreg::enums::{HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_EXPAND_SZ, REG_SZ};
#[cfg(target_os = "windows")]
use winreg::{RegKey, RegValue};

use crate::common::windows::clean_path_str;

const USER_ENV_KEY: &str = r"Environment";

pub fn normalize_path_entry(val: &str) -> String {
    clean_path_str(val)
}

pub fn path_contains_entry(path_value: &str, entry: &str) -> bool {
    let normalized_entry = normalize_path_entry(entry);
    if normalized_entry.is_empty() {
        return false;
    }
    for part in path_value.split(';') {
        if normalize_path_entry(part).eq_ignore_ascii_case(&normalized_entry) {
            return true;
        }
    }
    false
}

pub fn update_path_entries(current: &str, entry: &str, add: bool) -> String {
    let normalized_entry = normalize_path_entry(entry);
    let mut parts: Vec<String> = current
        .split(';')
        .filter_map(|part| {
            let p = part.trim();
            if p.is_empty() {
                return None;
            }
            if !add
                && !normalized_entry.is_empty()
                && normalize_path_entry(p).eq_ignore_ascii_case(&normalized_entry)
            {
                return None;
            }
            Some(p.to_string())
        })
        .collect();

    if add && !normalized_entry.is_empty() && !path_contains_entry(current, entry) {
        parts.push(normalized_entry);
    }

    parts.join(";")
}

pub fn query_gortex_user_path_status(bin_dir: &Path) -> (bool, Option<String>) {
    let entry = normalize_path_entry(&bin_dir.to_string_lossy());
    if entry.is_empty() {
        return (false, None);
    }
    let mut user_path = false;
    let mut err_msg = None;

    #[cfg(target_os = "windows")]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        match hkcu.open_subkey_with_flags(USER_ENV_KEY, KEY_READ) {
            Ok(key) => {
                if let Ok(val) = key.get_value::<String, _>("Path") {
                    user_path = path_contains_entry(&val, &entry);
                }
            }
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    err_msg = Some(format!("无法读取用户 PATH: {}", e));
                }
            }
        }
    }

    (user_path, err_msg)
}

#[cfg(target_os = "windows")]
fn update_registry_user_path_value(entry: &str, add: bool) -> Result<bool, std::io::Error> {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let key = if add {
        root.create_subkey_with_flags(USER_ENV_KEY, KEY_READ | KEY_WRITE)?
            .0
    } else {
        match root.open_subkey_with_flags(USER_ENV_KEY, KEY_READ | KEY_WRITE) {
            Ok(k) => k,
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    return Ok(false);
                }
                return Err(e);
            }
        }
    };

    let (current, val_type) = match key.get_raw_value("Path") {
        Ok(raw) => {
            let s = key.get_value::<String, _>("Path").unwrap_or_default();
            (s, raw.vtype)
        }
        Err(_) => {
            if !add {
                return Ok(false);
            }
            (String::new(), REG_SZ)
        }
    };

    let updated = update_path_entries(&current, entry, add);
    if updated == current {
        return Ok(false);
    }

    if val_type == REG_EXPAND_SZ {
        let val = RegValue {
            bytes: updated
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect(),
            vtype: REG_EXPAND_SZ,
        };
        key.set_raw_value("Path", &val)?;
    } else {
        key.set_value("Path", &updated)?;
    }

    Ok(true)
}

pub fn broadcast_environment_change() {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows_sys::Win32::Foundation::{LPARAM, WPARAM};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        };

        const HWND_BROADCAST: windows_sys::Win32::Foundation::HWND = 0xffff as _;
        let env_str: Vec<u16> = "Environment\0".encode_utf16().collect();
        let mut result: usize = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0 as WPARAM,
            env_str.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            5000,
            &mut result as *mut usize as *mut _,
        );
    }
}

pub fn register_gortex_user_path(bin_dir: &Path) -> Result<bool, String> {
    let entry = normalize_path_entry(&bin_dir.to_string_lossy());
    if entry.is_empty() {
        return Err("无效的 Gortex bin 目录路径".to_string());
    }

    #[cfg(target_os = "windows")]
    {
        let changed = update_registry_user_path_value(&entry, true)
            .map_err(|e| format!("写入用户 PATH 失败: {}", e))?;

        if changed {
            broadcast_environment_change();
        }

        let (present, err_opt) = query_gortex_user_path_status(bin_dir);
        if let Some(err) = err_opt {
            return Err(err);
        }
        if !present {
            return Err("用户 PATH 写入后仍未检测到当前项目 Gortex 目录".to_string());
        }
        Ok(changed)
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = entry;
        Ok(false)
    }
}

pub fn remove_gortex_user_path(bin_dir: &Path) -> Result<bool, String> {
    let entry = normalize_path_entry(&bin_dir.to_string_lossy());
    if entry.is_empty() {
        return Ok(false);
    }

    #[cfg(target_os = "windows")]
    {
        let changed = update_registry_user_path_value(&entry, false)
            .map_err(|e| format!("移除用户 PATH 失败: {}", e))?;

        if changed {
            broadcast_environment_change();
        }
        Ok(changed)
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = entry;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_path_isolation_across_multiple_gortex_dirs() {
        let mine = r"C:\EXEXX\code-Manager-rust\Gortex\bin";
        let other_a = r"D:\WorkA\Gortex\bin";
        let other_b = r"E:\Backup\gortex\bin";

        // Only other Gortex dirs present -> must NOT match mine
        let others_only = format!("{};{}", other_a, other_b);
        assert!(!path_contains_entry(&others_only, mine));
        assert!(path_contains_entry(&others_only, other_a));

        // Adding mine preserves other Gortex entries
        let added = update_path_entries(&others_only, mine, true);
        assert!(path_contains_entry(&added, mine));
        assert!(path_contains_entry(&added, other_a));
        assert!(path_contains_entry(&added, other_b));

        // Adding mine again with different slash/case is a no-op
        let added_again = update_path_entries(&added, r"c:/exexx/code-manager-rust/gortex/bin/", true);
        assert_eq!(added_again, added);

        // Removing mine ONLY removes mine and preserves other Gortex entries
        let removed = update_path_entries(&added, mine, false);
        assert!(!path_contains_entry(&removed, mine));
        assert!(path_contains_entry(&removed, other_a));
        assert!(path_contains_entry(&removed, other_b));
        assert_eq!(removed, format!("{};{}", other_a, other_b));
    }
}
