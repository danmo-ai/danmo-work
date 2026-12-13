use std::process::Command;

fn main() {
    // Release packs pass the release label (DQ_APP_VERSION); plain dev builds
    // fall back to `git describe` so the rail/About show the real repo version
    // instead of the crate's placeholder 0.1.0.
    println!("cargo:rerun-if-env-changed=DQ_APP_VERSION");
    println!("cargo:rerun-if-changed=../.git/HEAD");
    let version = std::env::var("DQ_APP_VERSION")
        .ok()
        .map(|v| v.trim().trim_start_matches('v').to_owned())
        .filter(|v| !v.is_empty())
        .or_else(git_describe)
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    println!("cargo:rustc-env=DANMO_APP_VERSION={version}");
}

fn git_describe() -> Option<String> {
    let out = Command::new("git")
        .args(["-C", "..", "describe", "--tags", "--always", "--dirty"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let seen = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let seen = seen.trim_start_matches('v').to_owned();
    (!seen.is_empty()).then_some(seen)
}
