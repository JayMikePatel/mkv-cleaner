use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=GIT_SHA");

    let head_path = Path::new(".git/HEAD");
    if head_path.exists() {
        println!("cargo:rerun-if-changed=.git/HEAD");
        if let Ok(head) = std::fs::read_to_string(head_path) {
            if let Some(ref_path) = head.trim().strip_prefix("ref: ") {
                let ref_file = Path::new(".git").join(ref_path.trim());
                if ref_file.exists() {
                    println!("cargo:rerun-if-changed={}", ref_file.display());
                } else if Path::new(".git/packed-refs").exists() {
                    println!("cargo:rerun-if-changed=.git/packed-refs");
                }
            }
        }
    }

    let git_sha = resolve_git_sha();
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let full_version = if git_sha == "unknown" {
        pkg_version
    } else {
        format!("{}+{}", pkg_version, git_sha)
    };

    println!("cargo:rustc-env=MKV_CLEANER_GIT_SHA={}", git_sha);
    println!("cargo:rustc-env=MKV_CLEANER_FULL_VERSION={}", full_version);
}

fn resolve_git_sha() -> String {
    if let Some(env_sha) = std::env::var("GIT_SHA")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "unknown")
    {
        return env_sha;
    }

    if let Ok(output) = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
    {
        if output.status.success() {
            if let Ok(stdout) = String::from_utf8(output.stdout) {
                let trimmed = stdout.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
    }

    "unknown".to_string()
}
