use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../.git/HEAD");
    if std::path::Path::new("../../.git/logs/HEAD").exists() {
        println!("cargo:rerun-if-changed=../../.git/logs/HEAD");
    }
    println!("cargo:rerun-if-env-changed=RJ_HOME_BUILD_TIMESTAMP");
    println!("cargo:rerun-if-env-changed=RJ_HOME_VERSION");

    let version = std::env::var("RJ_HOME_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let git_sha = Command::new("git")
        .args(["rev-parse", "--short=7", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or_else(|| "unknown".to_string(), |s| s.trim().to_string());

    let build_ts = std::env::var("RJ_HOME_BUILD_TIMESTAMP").unwrap_or_else(|_| {
        Command::new("date")
            .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map_or_else(
                || "1970-01-01T00:00:00Z".to_string(),
                |s| s.trim().to_string(),
            )
    });

    println!("cargo:rustc-env=RJ_HOME_VERSION={version}");
    println!("cargo:rustc-env=RJ_HOME_GIT_SHA={git_sha}");
    println!("cargo:rustc-env=RJ_HOME_BUILD_TIMESTAMP={build_ts}");
}
