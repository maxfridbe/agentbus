//! The version the panel shows: AGENTS_WIDGET_VERSION when set (a release build: its tag, yy.mmdd.##), else what git
//! says (the last tag, and how far past it), else "dev".

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=AGENTS_WIDGET_VERSION");
    for f in ["../.git/logs/HEAD", "../.git/refs/tags"] {
        if std::path::Path::new(f).exists() {
            println!("cargo:rerun-if-changed={f}");
        }
    }
    let version = std::env::var("AGENTS_WIDGET_VERSION").ok().filter(|v| !v.is_empty()).or_else(|| {
        let o = Command::new("git").args(["describe", "--tags", "--always"]).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
    });
    println!("cargo:rustc-env=PANEL_VERSION={}", version.filter(|v| !v.is_empty()).unwrap_or_else(|| "dev".into()));
}
