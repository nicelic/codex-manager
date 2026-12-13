fn main() {
    println!("cargo:rerun-if-changed=assets/tray.ico");
    println!("cargo:rerun-if-changed=../gortex");
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        use std::path::{Path, PathBuf};
        use std::process::Command;

        let out_dir = std::env::var("OUT_DIR").unwrap();
        let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        let icon_path = Path::new(&manifest_dir).join("assets").join("tray.ico");

        if icon_path.exists() {
            let rc_content = format!("1 ICON \"{}\"\n", icon_path.to_string_lossy().replace('\\', "/"));
            let rc_path = Path::new(&out_dir).join("tray.rc");

            match std::fs::write(&rc_path, rc_content) {
                Ok(()) => {
                    let obj_path = Path::new(&out_dir).join(if target_env == "msvc" {
                        "tray.res"
                    } else {
                        "tray.o"
                    });

                    let mut compiled = false;
                    if target_env == "msvc" {
                        let rc_exe = find_windows_rc_exe().unwrap_or_else(|| PathBuf::from("rc.exe"));
                        if let Ok(status) = Command::new(&rc_exe)
                            .arg("/nologo")
                            .arg("/fo")
                            .arg(&obj_path)
                            .arg(&rc_path)
                            .status()
                        {
                            if status.success() {
                                println!(
                                    "cargo:rustc-link-arg={}",
                                    obj_path.to_string_lossy().replace('\\', "/")
                                );
                                compiled = true;
                            }
                        }
                    }

                    if !compiled {
                        let mut cmd = Command::new("windres");
                        if target_env == "msvc" {
                            cmd.args(["-O", "coff"]);
                        }
                        match cmd.arg("-i").arg(&rc_path).arg("-o").arg(&obj_path).status() {
                            Ok(s) if s.success() => {
                                println!(
                                    "cargo:rustc-link-arg={}",
                                    obj_path.to_string_lossy().replace('\\', "/")
                                );
                            }
                            Ok(s) => {
                                println!(
                                    "cargo:warning=windres exited with status {} while embedding tray.ico",
                                    s
                                );
                            }
                            Err(err) => {
                                println!(
                                    "cargo:warning=failed to embed tray.ico ({}): {}",
                                    target_env, err
                                );
                            }
                        }
                    }
                }
                Err(err) => {
                    println!("cargo:warning=failed to write tray.rc: {}", err);
                }
            }
        }
    }
}

fn find_windows_rc_exe() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;

    if let Ok(dir) = std::env::var("WindowsSdkDir") {
        let base = PathBuf::from(dir).join("bin");
        if let Some(found) = find_rc_under_sdk_bin(&base) {
            return Some(found);
        }
    }

    let kits_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    find_rc_under_sdk_bin(&kits_bin)
}

fn find_rc_under_sdk_bin(base: &std::path::Path) -> Option<std::path::PathBuf> {
    let direct = base.join("x64").join("rc.exe");
    if direct.is_file() {
        return Some(direct);
    }

    let entries = std::fs::read_dir(base).ok()?;
    let mut versions: Vec<std::path::PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|candidate| candidate.is_file())
        .collect();
    versions.sort();
    versions.pop()
}
