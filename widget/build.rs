//! The version the panel shows: AGENTS_WIDGET_VERSION when set (a release build: its tag, yy.mmdd.##), else what git
//! says (the last tag, and how far past it), else "dev".

use std::process::Command;

fn main() {
    // linux_desk: the Wayland panel with the bus's scripts. api_bus: no scripts, the management API (Windows, Android).
    // web: the panel in a browser (Emscripten): a made-up bus in the page, no network, one thread.
    for c in ["linux_desk", "api_bus", "droid", "web"] {
        println!("cargo:rustc-check-cfg=cfg({c})");
    }
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let cfgs: &[&str] = match os.as_str() {
        "windows" => &["api_bus"],
        "android" => &["api_bus", "droid"],
        "emscripten" => &["api_bus", "web"],
        _ => &["linux_desk"],
    };
    for c in cfgs {
        println!("cargo:rustc-cfg={c}");
    }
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
