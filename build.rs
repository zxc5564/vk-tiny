use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(output) = Command::new("where").arg("rc.exe").output() {
        if output.status.success() {
            if let Some(first) = String::from_utf8_lossy(&output.stdout).lines().next() {
                let p = PathBuf::from(first.trim());
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(kits_bin) {
        let mut versions: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for dir in versions.into_iter().rev() {
            let candidate = dir.join("x64").join("rc.exe");
            if candidate.exists() {
                best = Some(candidate);
                break;
            }
        }
    }
    best
}

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest_path = manifest_dir.join("app.manifest");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}",
        manifest_path.display()
    );

    let rc_path = manifest_dir.join("app.rc");
    let ico_path = manifest_dir.join("assets").join("icon.ico");
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if rc_path.exists() && ico_path.exists() {
        if let Some(rc_exe) = find_rc_exe() {
            let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
            let res_path = out_dir.join("app.res");
            let status = Command::new(rc_exe)
                .current_dir(&manifest_dir)
                .arg("/nologo")
                .arg("/fo")
                .arg(&res_path)
                .arg(&rc_path)
                .status();
            if let Ok(st) = status {
                if st.success() && res_path.exists() {
                    println!("cargo:rustc-link-arg-bins={}", res_path.display());
                } else {
                    println!("cargo:warning=rc.exe failed to compile app.rc");
                }
            }
        } else {
            println!("cargo:warning=rc.exe not found; building without embedded icon resource");
        }
    }
}
