use std::{env, fs, path::PathBuf};

fn resolve_current_release_notes() -> String {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    let releases_dir = manifest_dir.join("..").join("..").join("docs").join("releases");
    println!("cargo:rerun-if-changed={}", releases_dir.display());
    println!("cargo:rerun-if-env-changed=BOOMFLOW_RELEASE_NOTES_FILE");

    let candidate = env::var("BOOMFLOW_RELEASE_NOTES_FILE")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
            let tag = if version.starts_with('v') || version.starts_with('V') {
                version
            } else {
                format!("v{version}")
            };
            releases_dir.join(format!("{tag}.md"))
        });

    if candidate.exists() {
        println!("cargo:rerun-if-changed={}", candidate.display());
        if let Ok(content) = fs::read_to_string(&candidate) {
            return content.replace("\r\n", "\n").trim().to_string();
        }
    }

    String::new()
}

fn main() {
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=../src/assets/boomflow.svg");
    for env_key in ["BOOMFLOW_RELEASE_NOTES_FILE"] {
        println!("cargo:rerun-if-env-changed={env_key}");
    }

    if let Ok(out_dir) = env::var("OUT_DIR") {
        let notes = resolve_current_release_notes();
        let target = PathBuf::from(out_dir).join("current_release_notes.txt");
        let _ = fs::write(target, notes);
    }

    tauri_build::build()
}
