//! Updates on Windows, from the GitHub releases: asked for the latest when the panel starts and every few hours; UPDATE
//! downloads its zip, checks it against the digest GitHub gives, and swaps the program's files (a running program can
//! be renamed, not overwritten: the old ones are kept as *.old until the next start). The bus's files and the settings
//! are not touched.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::*;

const LATEST: &str = "https://api.github.com/repos/maxfridbe/agentbus/releases/latest";
const ASSET: &str = "agentbus-panel-windows-x86_64.zip";
const FOLDER: &str = "agentbus-panel-windows-x86_64/";

pub(crate) struct Release {
    pub version: String,
    url: String,
    sha256: String,
}

/// A release's version, yy.mmdd.## (a build between releases is not one: it is left alone)
fn is_release(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 10 && b.iter().enumerate().all(|(i, c)| if i == 2 || i == 7 { *c == b'.' } else { c.is_ascii_digit() })
}

fn newer(latest: &str, current: &str) -> bool {
    is_release(latest) && is_release(current) && latest > current
}

fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(180))).build().into();
    let mut req = agent.get(url).header("User-Agent", "agents-widget");
    // (GitHub's API allows few calls without a login, from an address many share - CI's: a token there, if set)
    if url.starts_with("https://api.github.com/") {
        if let Some(t) = std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty()) {
            req = req.header("Authorization", &format!("Bearer {t}"));
        }
    }
    let mut r = req.call().map_err(|e| e.to_string())?;
    r.body_mut().with_config().limit(limit).read_to_vec().map_err(|e| e.to_string())
}

/// The latest release, when it is newer than `current`
pub(crate) fn check(current: &str) -> Result<Option<Release>, String> {
    if !is_release(current) {
        return Ok(None);
    }
    let v: serde_json::Value = serde_json::from_slice(&get(LATEST, 4 << 20)?).map_err(|e| e.to_string())?;
    let version = v["tag_name"].as_str().unwrap_or("").to_string();
    if !newer(&version, current) {
        return Ok(None);
    }
    let asset = v["assets"].as_array().into_iter().flatten().find(|a| a["name"] == ASSET).ok_or("the release has no Windows download")?;
    let url = asset["browser_download_url"].as_str().ok_or("no download address")?.to_string();
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).ok_or("GitHub gives no checksum for the download")?.to_string();
    Ok(Some(Release { version, url, sha256 }))
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(end);
    path.with_file_name(name)
}

/// Download, check, and put the release's files over those in `dir`; all of them or none
pub(crate) fn apply(release: &Release, dir: &Path) -> Result<(), String> {
    let zip = get(&release.url, 200 << 20)?;
    let got: String = Sha256::digest(&zip).iter().map(|b| format!("{b:02x}")).collect();
    if got != release.sha256 {
        return Err("the download does not match GitHub's checksum".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(|e| e.to_string())?;
    let mut files: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).map_err(|e| e.to_string())?;
        if f.is_dir() {
            continue;
        }
        // (a name that would leave the folder is refused; Compress-Archive may write backslashes)
        let name = f.name().replace('\\', "/");
        let Some(rel) = name.strip_prefix(FOLDER) else { continue };
        if rel.starts_with("config/") || rel.split('/').any(|p| p.is_empty() || p == ".." || p.contains(':')) {
            continue;
        }
        let mut data = Vec::new();
        f.read_to_end(&mut data).map_err(|e| e.to_string())?;
        files.push((dir.join(rel), data));
    }
    if !files.iter().any(|(p, _)| p.file_name().is_some_and(|n| n == "agents-widget.exe")) {
        return Err("the download has no agents-widget.exe".into());
    }
    let mut done: Vec<PathBuf> = Vec::new();
    for (path, data) in &files {
        // unchanged files stay (a font in use cannot be moved)
        if fs::read(path).is_ok_and(|old| old == *data) {
            continue;
        }
        let write = || -> std::io::Result<()> {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            if path.exists() {
                let old = beside(path, ".old");
                let _ = fs::remove_file(&old);
                fs::rename(path, old)?;
            }
            fs::write(path, data)
        };
        done.push(path.clone());
        if let Err(e) = write() {
            for p in done {
                let old = beside(&p, ".old");
                if old.exists() {
                    let _ = fs::remove_file(&p);
                    let _ = fs::rename(old, &p);
                }
            }
            return Err(format!("{}: {e}", path.display()));
        }
    }
    Ok(())
}

/// What the last update set aside
pub(crate) fn tidy(dir: &Path) {
    for sub in [dir.to_path_buf(), dir.join("fonts")] {
        for f in fs::read_dir(sub).into_iter().flatten().flatten() {
            if f.path().extension().is_some_and(|e| e == "old") {
                let _ = fs::remove_file(f.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_later_release_is_newer() {
        assert!(newer("26.1207.03", "26.1207.02"));
        assert!(newer("27.0101.01", "26.1231.09"));
        assert!(!newer("26.1207.02", "26.1207.02"));
        assert!(!newer("v0.1.0", "26.1207.02"));
        assert!(!newer("26.1207.03", "26.1207.02-4-gabc1234"));
        assert!(!newer("26.1207.03", "dev"));
    }
}
