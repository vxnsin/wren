use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::{Res, VERSION, delivery, httpc, util, webhook};

const RELEASES: &str = "https://api.github.com/repos/vxnsin/wren/releases/latest";
const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const MAX_BINARY: usize = 96 << 20;

#[derive(Serialize, Clone, Debug, Default)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub published: String,
    #[serde(skip)]
    pub asset: Option<String>,
    #[serde(skip)]
    pub sums: Option<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct State {
    pub latest: Option<Release>,
    pub checked: i64,
    pub error: Option<String>,
    pub applying: bool,
}

/// How this copy of wren was installed, which decides whether it can replace itself.
pub fn install() -> &'static str {
    if std::env::var_os("WREN_DOCKER").is_some() || std::path::Path::new("/.dockerenv").exists() {
        return "docker";
    }
    match std::env::current_exe() {
        Ok(p) if writable(&p) => "binary",
        Ok(_) => "readonly",
        Err(_) => "unknown",
    }
}

fn writable(exe: &std::path::Path) -> bool {
    let Some(dir) = exe.parent() else { return false };
    let probe = dir.join(format!(".wren-write-test-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(probe);
    ok
}

/// Name of the release file built for this platform.
pub fn asset_name() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "windows" => format!("wren-{arch}-windows.exe"),
        "macos" => format!("wren-{arch}-macos"),
        os => format!("wren-{arch}-{os}"),
    }
}

fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches('v');
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>());
    Some((it.next()?.ok()?, it.next().unwrap_or(Ok(0)).ok()?, it.next().unwrap_or(Ok(0)).ok()?))
}

pub fn newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn parse_release(v: &Value) -> Option<Release> {
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let tag = v["tag_name"].as_str()?;
    let want = asset_name();
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let find = |name: &str| {
        assets.iter().find(|a| a["name"].as_str() == Some(name)).and_then(|a| a["browser_download_url"].as_str()).map(str::to_string)
    };
    Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        notes: v["body"].as_str().unwrap_or("").chars().take(4000).collect(),
        url: v["html_url"].as_str().unwrap_or("").to_string(),
        published: v["published_at"].as_str().unwrap_or("").to_string(),
        asset: find(&want),
        sums: find("SHA256SUMS"),
    })
}

/// Asks GitHub for the latest release and remembers the answer.
pub async fn check(app: &Arc<App>) -> State {
    let result: Res<Option<Release>> = async {
        let r = httpc::fetch(RELEASES, 1 << 20, &[("Accept", "application/vnd.github+json")], Duration::from_secs(20)).await?;
        match r.status {
            200 => Ok(parse_release(&serde_json::from_slice(&r.body)?)),
            404 => Ok(None),
            s => Err(format!("GitHub answered {s}").into()),
        }
    }
    .await;
    let mut st = app.update.lock().expect("update state");
    st.checked = util::now();
    match result {
        Ok(rel) => {
            st.latest = rel;
            st.error = None;
        }
        Err(e) => st.error = Some(e.to_string()),
    }
    st.clone()
}

pub fn available(app: &App) -> Option<Release> {
    app.update.lock().expect("update state").latest.clone().filter(|r| newer(&r.version, VERSION))
}

pub fn status(app: &App) -> Value {
    let st = app.update.lock().expect("update state").clone();
    let install = install();
    let latest = st.latest.filter(|r| newer(&r.version, VERSION));
    let s = app.settings();
    json!({
        "current": VERSION,
        "can_apply": install == "binary" && latest.as_ref().is_some_and(|r| r.asset.is_some() && r.sums.is_some()),
        "latest": latest,
        "checked": st.checked,
        "error": st.error,
        "applying": st.applying,
        "install": install,
        "check": s.updates.check,
        "auto": s.updates.auto,
    })
}

/// Tells admins once per version: a message in their inbox and the `update.available` webhook.
async fn announce(app: &Arc<App>, rel: &Release) -> Res<()> {
    if app.store.kv_get("update-announced").await?.as_deref() == Some(rel.version.as_str()) {
        return Ok(());
    }
    let s = app.settings();
    let how = match install() {
        "binary" => "Press Update under Server > Overview in the web panel, or turn on automatic updates there.",
        "docker" => "Pull the new image and restart the container: docker compose pull && docker compose up -d",
        _ => "Replace the wren binary with the one from the release page and restart it.",
    };
    let body = format!(
        "From: wren <postmaster@{host}>\r\nTo: admins\r\nSubject: wren {v} is available\r\nDate: {date}\r\nMessage-ID: <update-{v}@{host}>\r\nAuto-Submitted: auto-generated\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThis server runs wren {cur}. Version {v} is out.\r\n\r\n{how}\r\n\r\n{notes}\r\n\r\n{url}\r\n",
        host = s.hostname,
        v = rel.version,
        cur = VERSION,
        date = util::rfc2822(util::now()),
        notes = rel.notes.replace("\r\n", "\n").replace('\n', "\r\n"),
        url = rel.url,
    );
    for u in app.store.users().await?.iter().filter(|u| u.admin && !u.disabled) {
        delivery::store_local(app, &u.address, body.as_bytes(), &Default::default(), Some("notifications")).await?;
    }
    webhook::emit(app, "update.available", json!({ "current": VERSION, "version": rel.version, "url": rel.url }));
    app.store.kv_put("update-announced", &rel.version).await?;
    crate::info!("wren {} is available ({})", rel.version, rel.url);
    Ok(())
}

pub async fn run(app: Arc<App>) {
    tokio::time::sleep(Duration::from_secs(30)).await;
    loop {
        if app.settings().updates.check {
            let st = check(&app).await;
            if let Some(e) = st.error {
                crate::warn!("update check: {e}");
            }
            if let Some(rel) = available(&app) {
                if let Err(e) = announce(&app, &rel).await {
                    crate::warn!("update notice: {e}");
                }
                if app.settings().updates.auto && install() == "binary" {
                    if let Err(e) = apply(&app).await {
                        crate::warn!("automatic update to {} failed: {e}", rel.version);
                    }
                }
            }
        }
        tokio::time::sleep(CHECK_EVERY).await;
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Expected digest for `name` from a `sha256sum` style file.
fn expected_sum(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (sum, file) = l.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name).then(|| sum.trim().to_ascii_lowercase())
    })
}

/// Downloads the release for this platform, checks its SHA-256, swaps the binary and asks main to restart.
pub async fn apply(app: &Arc<App>) -> Res<()> {
    if install() != "binary" {
        return Err("this installation cannot replace itself; update the container or package instead".into());
    }
    let rel = available(app).ok_or("no newer version known; check for updates first")?;
    let (Some(asset), Some(sums)) = (rel.asset.clone(), rel.sums.clone()) else {
        return Err(format!("release {} has no {} with checksums", rel.version, asset_name()).into());
    };
    {
        let mut st = app.update.lock().expect("update state");
        if st.applying {
            return Err("an update is already running".into());
        }
        st.applying = true;
    }
    let result = install_binary(&asset, &sums).await;
    app.update.lock().expect("update state").applying = false;
    result?;
    crate::info!("updated to wren {}, restarting", rel.version);
    app.restart.notify_one();
    Ok(())
}

async fn install_binary(asset: &str, sums: &str) -> Res<()> {
    let list = httpc::fetch(sums, 64 << 10, &[], Duration::from_secs(30)).await?;
    let want = expected_sum(&String::from_utf8_lossy(&list.body), &asset_name()).ok_or("SHA256SUMS does not list this platform")?;
    let bin = httpc::fetch(asset, MAX_BINARY, &[], Duration::from_secs(600)).await?;
    if bin.status != 200 {
        return Err(format!("download failed with {}", bin.status).into());
    }
    let got = hex(ring::digest::digest(&ring::digest::SHA256, &bin.body).as_ref());
    if got != want {
        return Err("the download does not match its checksum".into());
    }
    let exe = std::env::current_exe()?;
    let fresh = sibling(&exe, "new");
    let old = sibling(&exe, "old");
    tokio::fs::write(&fresh, &bin.body).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&fresh, std::fs::Permissions::from_mode(0o755)).await?;
    }
    let _ = tokio::fs::remove_file(&old).await;
    // Windows lets a running executable be renamed but not overwritten.
    tokio::fs::rename(&exe, &old).await?;
    if let Err(e) = tokio::fs::rename(&fresh, &exe).await {
        let _ = tokio::fs::rename(&old, &exe).await;
        return Err(e.into());
    }
    Ok(())
}

fn sibling(exe: &std::path::Path, ext: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{ext}"));
    exe.with_file_name(name)
}

/// Starts the new binary with the same arguments. On Unix it replaces this process.
pub fn restart() -> Res<()> {
    let exe = std::env::current_exe()?;
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(&exe).args(&args).exec();
        Err(err.into())
    }
    #[cfg(not(unix))]
    {
        std::process::Command::new(&exe).args(&args).env("WREN_RESTART_DELAY", "2").spawn()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("v1.0.0", "0.9.0"));
        assert!(newer("0.1.1", "0.1"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.1.0-rc1", "0.1.0"));
        assert!(!newer("garbage", "0.1.0"));
    }

    #[test]
    fn checksums() {
        let sums = "abc123  wren-x86_64-linux\nDEF456 *wren-x86_64-windows.exe\n";
        assert_eq!(expected_sum(sums, "wren-x86_64-linux").as_deref(), Some("abc123"));
        assert_eq!(expected_sum(sums, "wren-x86_64-windows.exe").as_deref(), Some("def456"));
        assert_eq!(expected_sum(sums, "wren-aarch64-macos"), None);
    }

    #[test]
    fn release_json() {
        let name = asset_name();
        let v = json!({
            "tag_name": "v0.2.0", "body": "Fixes", "html_url": "https://github.com/vxnsin/wren/releases/tag/v0.2.0",
            "published_at": "2026-12-01T10:00:00Z", "draft": false, "prerelease": false,
            "assets": [
                { "name": name, "browser_download_url": "https://example.org/bin" },
                { "name": "SHA256SUMS", "browser_download_url": "https://example.org/sums" },
            ],
        });
        let r = parse_release(&v).unwrap();
        assert_eq!(r.version, "0.2.0");
        assert_eq!(r.asset.as_deref(), Some("https://example.org/bin"));
        assert!(parse_release(&json!({ "tag_name": "v9.0.0", "prerelease": true })).is_none());
    }
}
