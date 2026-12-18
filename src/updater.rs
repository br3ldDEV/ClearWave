use crate::logger;
use crate::platform::WindowWake;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::time::Duration;

pub const RELEASES_LATEST_API: &str = "https://api.github.com/repos/br3ldDEV/ClearWave/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/br3ldDEV/ClearWave/releases/latest";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag_name: String,
    pub html_url: String,
    pub body: String,
    pub download_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: u64,
    pub can_self_update: bool,
}

#[derive(Debug, Clone)]
pub enum UpdateEvent {
    UpToDate,
    Available(ReleaseInfo),
    Progress(UpdateStage),
    ReadyToRestart,
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateStage {
    Downloading,
    Verifying,
    Installing,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parses a semver string like `"v1.2.3"`, `"1.2.3-rc1"`, or `"1.2"` into `(major, minor, patch)`.
#[cfg(test)]
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    parse_semver_full(raw).map(|(maj, min, pat, _)| (maj, min, pat))
}

fn parse_semver_full(raw: &str) -> Option<(u64, u64, u64, bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next()?;
    let (core, is_prerelease) = match without_build.split_once('-') {
        Some((c, pre)) => (c, !pre.is_empty()),
        None => (without_build, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, is_prerelease))
}

/// Returns `true` if `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver_full(current), parse_semver_full(candidate)) {
        (Some((c_maj, c_min, c_pat, c_pre)), Some((n_maj, n_min, n_pat, n_pre))) => {
            match (n_maj, n_min, n_pat).cmp(&(c_maj, c_min, c_pat)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                // Stable release is newer than a prerelease of the same version
                std::cmp::Ordering::Equal => c_pre && !n_pre,
            }
        }
        _ => false,
    }
}

/// Removes leftover `.old` / `.new` update files from a previous self-update.
pub fn cleanup_old_binaries() {
    let Ok(exe) = current_install_exe() else {
        return;
    };
    let Some(parent) = exe.parent() else {
        return;
    };
    let Some(name) = exe.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    for suffix in [".old", ".new"] {
        let p = parent.join(format!("{name}{suffix}"));
        if p.exists() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Spawns a non-blocking background thread to check GitHub Releases for a newer ClearWave version.
pub fn check_for_updates_async(tx: Sender<UpdateEvent>, wake: WindowWake, startup_delay: bool) {
    let _ = std::thread::Builder::new()
        .name("clearwave-update-check".to_string())
        .spawn(move || {
            if startup_delay {
                std::thread::sleep(Duration::from_secs(2));
            }
            logger::debug("UPDATE", format!("Checking {RELEASES_LATEST_API}"));
            match fetch_latest_release() {
                Ok(Some(info)) => {
                    logger::info(
                        "UPDATE",
                        format!(
                            "New version available: v{} (current v{}, self_update={})",
                            info.version, CURRENT_VERSION, info.can_self_update
                        ),
                    );
                    let _ = tx.send(UpdateEvent::Available(info));
                }
                Ok(None) => {
                    logger::debug(
                        "UPDATE",
                        format!("ClearWave v{CURRENT_VERSION} is up to date"),
                    );
                    let _ = tx.send(UpdateEvent::UpToDate);
                }
                Err(err) => {
                    logger::warn("UPDATE", format!("Update check failed: {err}"));
                    let _ = tx.send(UpdateEvent::Error(err));
                }
            }
            wake.wake_from_bg();
        });
}

/// Spawns a background thread to download, verify (`--selftest`), install, and restart into the new release.
pub fn perform_self_update_async(info: ReleaseInfo, tx: Sender<UpdateEvent>, wake: WindowWake) {
    let _ = std::thread::Builder::new()
        .name("clearwave-self-update".to_string())
        .spawn(move || {
            let send = |ev: UpdateEvent| {
                let _ = tx.send(ev);
                wake.wake_from_bg();
            };

            let Some(url) = info.download_url.clone() else {
                send(UpdateEvent::Error(
                    "No compatible prebuilt binary asset found for this platform".to_string(),
                ));
                return;
            };
            if !info.can_self_update {
                send(UpdateEvent::Error(
                    "Installation directory is read-only; please update via package manager or GitHub Releases"
                        .to_string(),
                ));
                return;
            }

            send(UpdateEvent::Progress(UpdateStage::Downloading));
            match download_verify_and_stage(&url, info.asset_name.as_deref(), &send) {
                Ok(()) => {
                    logger::info(
                        "UPDATE",
                        format!("Update to v{} staged successfully; restarting", info.version),
                    );
                    send(UpdateEvent::ReadyToRestart);
                }
                Err(err) => {
                    logger::error("UPDATE", format!("Auto-update failed: {err}"));
                    send(UpdateEvent::Error(err));
                }
            }
        });
}

fn fetch_latest_release() -> Result<Option<ReleaseInfo>, String> {
    match http_get_text(RELEASES_LATEST_API) {
        Ok(body) => {
            let gh: GhRelease = serde_json::from_str(&body)
                .map_err(|e| format!("Invalid GitHub API JSON: {e}"))?;

            if gh.draft || gh.prerelease {
                return Ok(None);
            }
            if !is_newer_version(CURRENT_VERSION, &gh.tag_name) {
                return Ok(None);
            }

            let version = gh
                .tag_name
                .trim()
                .trim_start_matches(['v', 'V'])
                .to_string();
            let asset = pick_platform_asset(&gh.assets);
            let can_self_update = asset.is_some() && is_current_exe_writable();

            Ok(Some(ReleaseInfo {
                version,
                tag_name: gh.tag_name,
                html_url: if gh.html_url.is_empty() {
                    RELEASES_PAGE_URL.to_string()
                } else {
                    gh.html_url
                },
                body: gh.body,
                download_url: asset.map(|a| a.browser_download_url.clone()),
                asset_name: asset.map(|a| a.name.clone()),
                asset_size: asset.map(|a| a.size).unwrap_or(0),
                can_self_update,
            }))
        }
        Err(api_err) => {
            logger::warn(
                "UPDATE",
                format!("GitHub API failed ({api_err}); falling back to releases redirect"),
            );
            fetch_latest_release_via_redirect().map_err(|_| api_err)
        }
    }
}

fn extract_tag_from_release_url(url: &str) -> Option<String> {
    let trimmed = url.trim().trim_end_matches('/');
    let (_, tag) = trimmed.rsplit_once("/releases/tag/")?;
    let tag = tag.split(['?', '#']).next()?.trim();
    if tag.is_empty() {
        None
    } else {
        Some(tag.to_string())
    }
}

fn default_platform_asset_name(version: &str) -> Option<String> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        let _ = version;
        Some("clearwave.exe".to_string())
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(format!("clearwave-{version}-linux-x86_64.tar.gz"))
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        let _ = version;
        None
    }
}

fn fetch_latest_release_via_redirect() -> Result<Option<ReleaseInfo>, String> {
    let final_url = http_resolve_redirect(RELEASES_PAGE_URL)?;
    let Some(tag_name) = extract_tag_from_release_url(&final_url) else {
        return Err(format!("Unexpected release redirect URL: {final_url}"));
    };
    if !is_newer_version(CURRENT_VERSION, &tag_name) {
        return Ok(None);
    }
    let version = tag_name
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    let asset_name = default_platform_asset_name(&version);
    let download_url = asset_name.as_ref().map(|name| {
        format!("https://github.com/br3ldDEV/ClearWave/releases/download/{tag_name}/{name}")
    });
    let can_self_update = download_url.is_some() && is_current_exe_writable();

    Ok(Some(ReleaseInfo {
        version,
        tag_name,
        html_url: final_url,
        body: String::new(),
        download_url,
        asset_name,
        asset_size: 0,
        can_self_update,
    }))
}

fn http_resolve_redirect(url: &str) -> Result<String, String> {
    let ua = format!("ClearWave/{CURRENT_VERSION}");

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-A",
            &ua,
            "-o",
            "NUL",
            "-w",
            "%{url_effective}",
            url,
        ]);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let effective = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !effective.is_empty() {
                    return Ok(effective);
                }
            }
        }
        let esc_url = url.replace('\'', "''");
        let ps_script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             (Invoke-WebRequest -UseBasicParsing -TimeoutSec 15 -Uri '{esc_url}' -Headers @{{'User-Agent'='{ua}'}}).BaseResponse.ResponseUri.AbsoluteUri"
        );
        let mut ps = Command::new("powershell.exe");
        configure_hidden(&mut ps);
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &ps_script]);
        let out = ps
            .output()
            .map_err(|e| format!("Failed to resolve redirect: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Redirect error: {stderr}"));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("curl");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-A",
            &ua,
            "-o",
            "/dev/null",
            "-w",
            "%{url_effective}",
            url,
        ]);
        match cmd.output() {
            Ok(out) if out.status.success() => {
                let effective = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !effective.is_empty() {
                    return Ok(effective);
                }
                Err("Empty redirect URL".to_string())
            }
            _ => {
                let mut wget = Command::new("wget");
                configure_hidden(&mut wget);
                wget.args([
                    "--spider",
                    "-S",
                    "--timeout=15",
                    &format!("--user-agent={ua}"),
                    url,
                ]);
                let out = wget
                    .output()
                    .map_err(|e| format!("Neither curl nor wget succeeded: {e}"))?;
                let stderr = String::from_utf8_lossy(&out.stderr);
                for line in stderr.lines() {
                    let trimmed = line.trim();
                    if let Some(loc) = trimmed
                        .strip_prefix("Location:")
                        .or_else(|| trimmed.strip_prefix("location:"))
                    {
                        let candidate = loc.trim().split_whitespace().next().unwrap_or("");
                        if candidate.contains("/releases/tag/") {
                            return Ok(candidate.to_string());
                        }
                    }
                }
                Err("Could not determine latest release redirect".to_string())
            }
        }
    }
}

fn pick_platform_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        assets.iter().find(|a| {
            let l = a.name.to_lowercase();
            l.ends_with(".exe") && l.contains("clearwave")
        })
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        assets.iter().find(|a| {
            let l = a.name.to_lowercase();
            l.ends_with("linux-x86_64.tar.gz")
        })
    }
    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        let _ = assets;
        None
    }
}

fn current_install_exe() -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        if !appimage.is_empty() {
            return Ok(PathBuf::from(appimage));
        }
    }
    std::env::current_exe().map_err(|e| format!("Cannot locate current executable: {e}"))
}

/// Checks whether the directory holding the running executable is writable by the current user.
fn is_current_exe_writable() -> bool {
    #[cfg(target_os = "linux")]
    if std::env::var_os("APPIMAGE").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let Ok(exe) = current_install_exe() else {
        return false;
    };
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(format!(".clearwave_probe_{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn configure_hidden(cmd: &mut Command) {
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

fn http_get_text(url: &str) -> Result<String, String> {
    let ua = format!("ClearWave/{CURRENT_VERSION}");

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            &ua,
            url,
        ]);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return String::from_utf8(out.stdout)
                    .map_err(|e| format!("Invalid UTF-8 response: {e}"));
            }
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                format!("HTTP request failed ({})", out.status)
            } else {
                stderr
            });
        }
        // Fallback to PowerShell if curl.exe is unavailable
        let esc_url = url.replace('\'', "''");
        let ps_script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
             [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             (Invoke-WebRequest -UseBasicParsing -TimeoutSec 15 -Uri '{esc_url}' -Headers @{{'User-Agent'='{ua}';'Accept'='application/vnd.github+json'}}).Content"
        );
        let mut ps = Command::new("powershell.exe");
        configure_hidden(&mut ps);
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &ps_script]);
        let out = ps
            .output()
            .map_err(|e| format!("Failed to invoke HTTP client: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("HTTP error: {stderr}"));
        }
        String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8 response: {e}"))
    }

    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("curl");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            &ua,
            url,
        ]);
        match cmd.output() {
            Ok(out) => {
                if out.status.success() {
                    return String::from_utf8(out.stdout)
                        .map_err(|e| format!("Invalid UTF-8 response: {e}"));
                }
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if stderr.is_empty() {
                    format!("curl failed ({})", out.status)
                } else {
                    stderr
                });
            }
            Err(_) => {
                // Fallback to wget on minimal Linux installations
                let mut wget = Command::new("wget");
                configure_hidden(&mut wget);
                wget.args([
                    "-qO-",
                    "--timeout=15",
                    "--header=Accept: application/vnd.github+json",
                    &format!("--user-agent={ua}"),
                    url,
                ]);
                let out = wget
                    .output()
                    .map_err(|e| format!("Neither curl nor wget found: {e}"))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    return Err(format!("wget failed: {stderr}"));
                }
                String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8 response: {e}"))
            }
        }
    }
}

fn http_download_file(url: &str, dest: &Path) -> Result<(), String> {
    let ua = format!("ClearWave/{CURRENT_VERSION}");
    let dest_str = dest.to_string_lossy().to_string();

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "-A",
            &ua,
            "-o",
            &dest_str,
            url,
        ]);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Ok(());
            }
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Download failed: {stderr}"));
        }
        let esc_url = url.replace('\'', "''");
        let esc_dest = dest_str.replace('\'', "''");
        let ps_script = format!(
            "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12; \
             Invoke-WebRequest -UseBasicParsing -TimeoutSec 180 -Uri '{esc_url}' -Headers @{{'User-Agent'='{ua}'}} -OutFile '{esc_dest}'"
        );
        let mut ps = Command::new("powershell.exe");
        configure_hidden(&mut ps);
        ps.args(["-NoProfile", "-NonInteractive", "-Command", &ps_script]);
        let out = ps
            .output()
            .map_err(|e| format!("Failed to start download: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Download failed: {stderr}"));
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("curl");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "-A",
            &ua,
            "-o",
            &dest_str,
            url,
        ]);
        match cmd.output() {
            Ok(out) => {
                if out.status.success() {
                    Ok(())
                } else {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(format!("Download failed: {stderr}"))
                }
            }
            Err(_) => {
                let mut wget = Command::new("wget");
                configure_hidden(&mut wget);
                wget.args([
                    "-q",
                    "--timeout=180",
                    &format!("--user-agent={ua}"),
                    "-O",
                    &dest_str,
                    url,
                ]);
                let out = wget
                    .output()
                    .map_err(|e| format!("Neither curl nor wget found: {e}"))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    return Err(format!("Download failed: {stderr}"));
                }
                Ok(())
            }
        }
    }
}

fn sanitize_asset_name(asset_name: Option<&str>) -> &str {
    asset_name
        .and_then(|name| {
            let after_slashes = name.rsplit(['/', '\\']).next().unwrap_or("");
            Path::new(after_slashes)
                .file_name()
                .and_then(|s| s.to_str())
        })
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .unwrap_or("clearwave_update.bin")
}

fn relaunch_flags() -> Vec<&'static str> {
    let mut flags = Vec::new();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--portable" if !flags.contains(&"--portable") => flags.push("--portable"),
            "--tray" if !flags.contains(&"--tray") => flags.push("--tray"),
            _ => {}
        }
    }
    flags
}

fn download_verify_and_stage(
    url: &str,
    asset_name: Option<&str>,
    send: &dyn Fn(UpdateEvent),
) -> Result<(), String> {
    let tmp_dir = std::env::temp_dir().join(format!("clearwave-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("Failed to create temp dir: {e}"))?;

    let dl_name = sanitize_asset_name(asset_name);
    let dl_path = tmp_dir.join(dl_name);
    http_download_file(url, &dl_path)?;

    let meta = std::fs::metadata(&dl_path)
        .map_err(|e| format!("Downloaded file missing: {e}"))?;
    if meta.len() < 500_000 {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!(
            "Downloaded file unexpectedly small ({} bytes)",
            meta.len()
        ));
    }

    send(UpdateEvent::Progress(UpdateStage::Verifying));

    #[cfg(target_os = "linux")]
    let new_binary = {
        let mut tar = Command::new("tar");
        configure_hidden(&mut tar);
        tar.args(["-xzf"])
            .arg(&dl_path)
            .arg("-C")
            .arg(&tmp_dir);
        let out = tar
            .output()
            .map_err(|e| format!("Failed to run tar: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!("Failed to extract archive: {stderr}"));
        }
        let candidate = tmp_dir.join("clearwave-linux-x86_64").join("clearwave");
        if !candidate.is_file() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err("Extracted archive does not contain clearwave binary".to_string());
        }
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755));
        candidate
    };

    #[cfg(windows)]
    let new_binary = dl_path.clone();

    #[cfg(not(any(windows, target_os = "linux")))]
    let new_binary = dl_path.clone();

    // Run `--selftest` on the newly downloaded binary before replacing the installed one
    let mut test_cmd = Command::new(&new_binary);
    configure_hidden(&mut test_cmd);
    test_cmd.arg("--selftest").current_dir(&tmp_dir);
    let test_out = test_cmd
        .output()
        .map_err(|e| format!("Failed to verify downloaded binary: {e}"))?;
    if !test_out.status.success() {
        let stderr = String::from_utf8_lossy(&test_out.stderr).trim().to_string();
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!("New binary failed self-test: {stderr}"));
    }

    send(UpdateEvent::Progress(UpdateStage::Installing));
    let target_exe = current_install_exe()?;

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        let parent = target_exe
            .parent()
            .ok_or_else(|| "Invalid executable directory".to_string())?;
        let staged = parent.join(format!(".clearwave.update.{}", std::process::id()));
        std::fs::copy(&new_binary, &staged)
            .map_err(|e| format!("Failed to stage binary: {e}"))?;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Failed to set permissions: {e}"))?;
        // Atomic rename avoids ETXTBSY on running Linux executables
        std::fs::rename(&staged, &target_exe)
            .map_err(|e| format!("Failed to replace executable: {e}"))?;

        // Update user icon if bundled
        let bundled_icon = tmp_dir.join("clearwave-linux-x86_64").join("icon512.png");
        if bundled_icon.is_file() {
            if let Ok(home) = std::env::var("HOME") {
                let icon_dst = PathBuf::from(home)
                    .join(".local/share/icons/hicolor/512x512/apps/clearwave.png");
                if icon_dst.parent().is_some_and(|p| p.is_dir()) {
                    let _ = std::fs::copy(&bundled_icon, &icon_dst);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);

        // Relaunch after the current instance releases its SingleInstance lock
        let flags = relaunch_flags();
        let mut sh = Command::new("sh");
        sh.args(["-c", "sleep 0.7; exec \"$@\"", "_"])
            .arg(&target_exe);
        for flag in &flags {
            sh.arg(flag);
        }
        let _ = sh
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        Ok(())
    }

    #[cfg(windows)]
    {
        let parent = target_exe
            .parent()
            .ok_or_else(|| "Invalid executable directory".to_string())?;
        let mut new_os = target_exe.as_os_str().to_os_string();
        new_os.push(".new");
        let staged_new = PathBuf::from(new_os);
        let mut old_os = target_exe.as_os_str().to_os_string();
        old_os.push(".old");
        let staged_old = PathBuf::from(old_os);
        std::fs::copy(&new_binary, &staged_new)
            .map_err(|e| format!("Failed to stage updated executable: {e}"))?;

        let pid = std::process::id();
        let flags = relaunch_flags();
        let arg_list = if flags.is_empty() {
            String::new()
        } else {
            let quoted = flags
                .iter()
                .map(|f| format!("'{f}'"))
                .collect::<Vec<_>>()
                .join(",");
            format!(" -ArgumentList @({quoted})")
        };
        let esc = |p: &Path| p.to_string_lossy().replace('\'', "''");
        let ps_script = format!(
            "$ErrorActionPreference = 'Stop'; \
             Wait-Process -Id {pid} -Timeout 15 -ErrorAction SilentlyContinue; \
             Start-Sleep -Milliseconds 350; \
             try {{ \
                 Remove-Item -LiteralPath '{old}' -Force -ErrorAction SilentlyContinue; \
                 Move-Item -LiteralPath '{cur}' -Destination '{old}' -Force; \
                 Move-Item -LiteralPath '{new}' -Destination '{cur}' -Force; \
                 Start-Process -FilePath '{cur}'{arg_list} -WorkingDirectory '{dir}'; \
             }} catch {{ \
                 if (Test-Path -LiteralPath '{old}') {{ \
                     Move-Item -LiteralPath '{old}' -Destination '{cur}' -Force -ErrorAction SilentlyContinue; \
                 }} \
                 exit 1; \
             }}; \
             Start-Sleep -Seconds 1; \
             Remove-Item -LiteralPath '{old}' -Force -ErrorAction SilentlyContinue; \
             Remove-Item -LiteralPath '{tmp}' -Recurse -Force -ErrorAction SilentlyContinue",
            old = esc(&staged_old),
            cur = esc(&target_exe),
            new = esc(&staged_new),
            dir = esc(parent),
            tmp = esc(&tmp_dir),
            arg_list = arg_list,
        );

        let mut helper = Command::new("powershell.exe");
        configure_hidden(&mut helper);
        helper
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        helper
            .spawn()
            .map_err(|e| format!("Failed to spawn update installer: {e}"))?;
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (target_exe, new_binary, tmp_dir);
        Err("Self-update is only supported on Windows and Linux".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("1.0.0"), Some((1, 0, 0)));
        assert_eq!(parse_semver("v1.1.0"), Some((1, 1, 0)));
        assert_eq!(parse_semver("V2.10.3-beta.1"), Some((2, 10, 3)));
        assert_eq!(parse_semver("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver("invalid"), None);

        assert!(is_newer_version("1.0.0", "v1.1.0"));
        assert!(is_newer_version("1.1.0", "v1.1.1"));
        assert!(is_newer_version("1.2.0", "v1.10.0"));
        assert!(is_newer_version("1.2.0-rc1", "v1.2.0"));
        assert!(!is_newer_version("1.2.0", "v1.2.0-rc1"));
        assert!(!is_newer_version("1.1.0", "v1.1.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));

        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/br3ldDEV/ClearWave/releases/tag/v1.2.0"
            ),
            Some("v1.2.0".to_string())
        );
        assert_eq!(
            extract_tag_from_release_url(
                "https://github.com/br3ldDEV/ClearWave/releases/latest"
            ),
            None
        );
    }

    #[test]
    fn sanitizes_downloaded_asset_name() {
        assert_eq!(sanitize_asset_name(Some("clearwave.exe")), "clearwave.exe");
        assert_eq!(
            sanitize_asset_name(Some("../evil/clearwave.exe")),
            "clearwave.exe"
        );
        assert_eq!(
            sanitize_asset_name(Some(r"..\..\clearwave.exe")),
            "clearwave.exe"
        );
        assert_eq!(sanitize_asset_name(Some("..")), "clearwave_update.bin");
        assert_eq!(sanitize_asset_name(Some("")), "clearwave_update.bin");
        assert_eq!(sanitize_asset_name(None), "clearwave_update.bin");
    }
}
