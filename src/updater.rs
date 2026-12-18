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
    pub sha256sums_url: Option<String>,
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Str(String),
}

fn parse_semver_full(raw: &str) -> Option<(u64, u64, u64, Vec<PreIdent>)> {
    let trimmed = raw.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let without_build = trimmed.split('+').next()?;
    let (core, pre_str) = match without_build.split_once('-') {
        Some((c, pre)) => {
            if pre.is_empty() {
                return None;
            }
            (c, Some(pre))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(p) = pre_str {
        for ident in p.split('.') {
            if ident.is_empty() {
                return None;
            }
            if ident.chars().all(|c| c.is_ascii_digit()) {
                pre.push(PreIdent::Num(ident.parse::<u64>().ok()?));
            } else if ident
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
            {
                pre.push(PreIdent::Str(ident.to_string()));
            } else {
                return None;
            }
        }
    }
    Some((major, minor, patch, pre))
}

fn cmp_prerelease(a: &[PreIdent], b: &[PreIdent]) -> std::cmp::Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return std::cmp::Ordering::Equal,
        (true, false) => return std::cmp::Ordering::Greater,
        (false, true) => return std::cmp::Ordering::Less,
        (false, false) => {}
    }
    for (x, y) in a.iter().zip(b.iter()) {
        let ord = match (x, y) {
            (PreIdent::Num(nx), PreIdent::Num(ny)) => nx.cmp(ny),
            (PreIdent::Num(_), PreIdent::Str(_)) => std::cmp::Ordering::Less,
            (PreIdent::Str(_), PreIdent::Num(_)) => std::cmp::Ordering::Greater,
            (PreIdent::Str(sx), PreIdent::Str(sy)) => sx.cmp(sy),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Returns `true` if `candidate` is strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver_full(current), parse_semver_full(candidate)) {
        (Some((c_maj, c_min, c_pat, c_pre)), Some((n_maj, n_min, n_pat, n_pre))) => {
            match (n_maj, n_min, n_pat).cmp(&(c_maj, c_min, c_pat)) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => {
                    cmp_prerelease(&n_pre, &c_pre) == std::cmp::Ordering::Greater
                }
            }
        }
        _ => false,
    }
}

fn validate_https_url(url: &str, allowed_hosts: &[&str]) -> Result<(), String> {
    if url.is_empty() || url.starts_with('-') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid update URL".to_string());
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "Update URL must use HTTPS".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if authority.contains('@') {
        return Err("Update URL must not contain userinfo".to_string());
    } else {
        authority.split(':').next().unwrap_or("").to_ascii_lowercase()
    };
    if !allowed_hosts.iter().any(|h| host == *h) {
        return Err(format!("Disallowed update host: {host}"));
    }
    Ok(())
}

#[cfg(windows)]
fn escape_ps_single_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}' => {
                out.push(ch);
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn create_private_update_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0u32..16 {
        let dir = base.join(format!("clearwave-update-{pid}-{nanos:x}-{attempt}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                }
                return Ok(dir);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to create temp dir: {e}")),
        }
    }
    Err("Failed to create unique temp dir for update".to_string())
}

struct TempDirGuard {
    path: Option<PathBuf>,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    #[cfg(windows)]
    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_dir_all(p);
        }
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
            match download_verify_and_stage(
                &url,
                info.asset_name.as_deref(),
                info.asset_size,
                info.sha256sums_url.as_deref(),
                &send,
            ) {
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

            let version = gh.tag_name.trim();
            let version = version
                .strip_prefix('v')
                .or_else(|| version.strip_prefix('V'))
                .unwrap_or(version)
                .to_string();
            let asset = pick_platform_asset(&gh.assets);
            let validated_dl = asset
                .map(|a| a.browser_download_url.clone())
                .filter(|u| {
                    validate_https_url(u, &["github.com", "objects.githubusercontent.com"]).is_ok()
                });
            let validated_sums = gh
                .assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
                .map(|a| a.browser_download_url.clone())
                .filter(|u| {
                    validate_https_url(u, &["github.com", "objects.githubusercontent.com"]).is_ok()
                });
            let can_self_update = validated_dl.is_some() && is_current_exe_writable();

            Ok(Some(ReleaseInfo {
                version,
                tag_name: gh.tag_name,
                html_url: if gh.html_url.is_empty()
                    || validate_https_url(&gh.html_url, &["github.com"]).is_err()
                {
                    RELEASES_PAGE_URL.to_string()
                } else {
                    gh.html_url
                },
                body: gh.body,
                download_url: validated_dl,
                asset_name: asset.map(|a| a.name.clone()),
                asset_size: asset.map(|a| a.size).unwrap_or(0),
                sha256sums_url: validated_sums,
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
    let version = tag_name.trim();
    let version = version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version)
        .to_string();
    let asset_name = default_platform_asset_name(&version);
    let download_url = asset_name.as_ref().map(|name| {
        format!("https://github.com/br3ldDEV/ClearWave/releases/download/{tag_name}/{name}")
    });
    let sha256sums_url = Some(format!(
        "https://github.com/br3ldDEV/ClearWave/releases/download/{tag_name}/SHA256SUMS.txt"
    ));
    let can_self_update = download_url.is_some() && is_current_exe_writable();

    Ok(Some(ReleaseInfo {
        version,
        tag_name,
        html_url: final_url,
        body: String::new(),
        download_url,
        asset_name,
        asset_size: 0,
        sha256sums_url,
        can_self_update,
    }))
}

fn http_resolve_redirect(url: &str) -> Result<String, String> {
    validate_https_url(url, &["github.com", "api.github.com"])?;
    let ua = format!("ClearWave/{CURRENT_VERSION}");

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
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
            "--",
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
        let esc_url = escape_ps_single_quoted(url);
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
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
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
            "--",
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
                    "--https-only",
                    "--timeout=15",
                    &format!("--user-agent={ua}"),
                    "--",
                    url,
                ]);
                let out = wget
                    .output()
                    .map_err(|e| format!("Neither curl nor wget succeeded: {e}"))?;
                let stderr = String::from_utf8_lossy(&out.stderr);
                let mut latest_match: Option<String> = None;
                for line in stderr.lines() {
                    let trimmed = line.trim();
                    if let Some((name, value)) = trimmed.split_once(':') {
                        if name.eq_ignore_ascii_case("location") {
                            let candidate = value.trim().split_whitespace().next().unwrap_or("");
                            if candidate.contains("/releases/tag/") {
                                latest_match = Some(candidate.to_string());
                            }
                        }
                    }
                }
                latest_match.ok_or_else(|| "Could not determine latest release redirect".to_string())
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
    validate_https_url(url, &["api.github.com", "github.com"])?;
    let ua = format!("ClearWave/{CURRENT_VERSION}");

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            &ua,
            "--",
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
        let esc_url = escape_ps_single_quoted(url);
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
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "8",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-A",
            &ua,
            "--",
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
                    "--https-only",
                    "--timeout=15",
                    "--header=Accept: application/vnd.github+json",
                    &format!("--user-agent={ua}"),
                    "--",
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
    validate_https_url(url, &["github.com", "objects.githubusercontent.com"])?;
    let ua = format!("ClearWave/{CURRENT_VERSION}");
    let dest_str = dest.to_string_lossy().to_string();

    #[cfg(windows)]
    {
        let mut cmd = Command::new("curl.exe");
        configure_hidden(&mut cmd);
        cmd.args([
            "-fSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "-A",
            &ua,
            "-o",
            &dest_str,
            "--",
            url,
        ]);
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Ok(());
            }
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("Download failed: {stderr}"));
        }
        let esc_url = escape_ps_single_quoted(url);
        let esc_dest = escape_ps_single_quoted(&dest_str);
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
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "180",
            "-A",
            &ua,
            "-o",
            &dest_str,
            "--",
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
                    "--https-only",
                    "--timeout=180",
                    &format!("--user-agent={ua}"),
                    "-O",
                    &dest_str,
                    "--",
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

fn parse_sha256sum_for_asset(manifest: &str, asset_name: &str) -> Option<String> {
    let target = sanitize_asset_name(Some(asset_name));
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && sanitize_asset_name(Some(name)).eq_ignore_ascii_case(target)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn compute_file_sha256(path: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("certutil.exe");
        configure_hidden(&mut cmd);
        cmd.args(["-hashfile"]).arg(path).arg("SHA256");
        let out = cmd
            .output()
            .map_err(|e| format!("Failed to run certutil.exe for SHA-256: {e}"))?;
        if !out.status.success() {
            return Err("certutil.exe failed to compute SHA-256".to_string());
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let candidate: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if candidate.len() == 64 && candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(candidate.to_ascii_lowercase());
            }
        }
        Err("Failed to parse certutil.exe SHA-256 output".to_string())
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sha256sum");
        configure_hidden(&mut cmd);
        cmd.arg(path);
        let out = cmd
            .output()
            .map_err(|e| format!("Failed to run sha256sum: {e}"))?;
        if !out.status.success() {
            return Err("sha256sum failed".to_string());
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let hash = stdout
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(hash)
        } else {
            Err("Failed to parse sha256sum output".to_string())
        }
    }
}

fn download_verify_and_stage(
    url: &str,
    asset_name: Option<&str>,
    expected_size: u64,
    sha256sums_url: Option<&str>,
    send: &dyn Fn(UpdateEvent),
) -> Result<(), String> {
    validate_https_url(url, &["github.com", "objects.githubusercontent.com"])?;
    #[allow(unused_mut)]
    let mut tmp_guard = TempDirGuard::new(create_private_update_dir()?);
    let tmp_dir = tmp_guard.path().to_path_buf();

    let dl_name = sanitize_asset_name(asset_name);
    let dl_path = tmp_dir.join(dl_name);
    http_download_file(url, &dl_path)?;

    let meta = std::fs::symlink_metadata(&dl_path)
        .map_err(|e| format!("Downloaded file missing: {e}"))?;
    if !meta.file_type().is_file() {
        return Err("Downloaded update path is not a regular file".to_string());
    }
    if meta.len() < 500_000 {
        return Err(format!(
            "Downloaded file unexpectedly small ({} bytes)",
            meta.len()
        ));
    }
    if expected_size > 0 && meta.len() != expected_size {
        return Err(format!(
            "Downloaded file size mismatch (expected {expected_size}, got {})",
            meta.len()
        ));
    }

    send(UpdateEvent::Progress(UpdateStage::Verifying));

    if let Some(sums_url) = sha256sums_url {
        let sums_path = tmp_dir.join("SHA256SUMS.txt");
        match http_download_file(sums_url, &sums_path) {
            Ok(()) => {
                let manifest = std::fs::read_to_string(&sums_path)
                    .map_err(|e| format!("Failed to read SHA256SUMS.txt: {e}"))?;
                if let Some(expected_hash) = parse_sha256sum_for_asset(&manifest, dl_name) {
                    let actual_hash = compute_file_sha256(&dl_path)?;
                    if actual_hash != expected_hash {
                        return Err(format!(
                            "SHA-256 checksum mismatch for {dl_name} (expected {expected_hash}, got {actual_hash})"
                        ));
                    }
                    logger::info("UPDATE", format!("SHA-256 verified for {dl_name}"));
                } else {
                    logger::warn(
                        "UPDATE",
                        format!("SHA256SUMS.txt did not contain entry for {dl_name}"),
                    );
                }
            }
            Err(err) => {
                logger::warn(
                    "UPDATE",
                    format!("SHA256SUMS.txt unavailable ({err}); continuing with size + selftest"),
                );
            }
        }
    }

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
            return Err(format!("Failed to extract archive: {stderr}"));
        }
        let candidate = tmp_dir.join("clearwave-linux-x86_64").join("clearwave");
        let cand_meta = std::fs::symlink_metadata(&candidate)
            .map_err(|_| "Extracted archive does not contain clearwave binary".to_string())?;
        if !cand_meta.file_type().is_file() {
            return Err("Extracted clearwave binary is not a regular file".to_string());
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
        if std::fs::symlink_metadata(&bundled_icon)
            .is_ok_and(|m| m.file_type().is_file())
        {
            if let Ok(home) = std::env::var("HOME") {
                let icon_dst = PathBuf::from(home)
                    .join(".local/share/icons/hicolor/512x512/apps/clearwave.png");
                if icon_dst.parent().is_some_and(|p| p.is_dir()) {
                    let _ = std::fs::copy(&bundled_icon, &icon_dst);
                }
            }
        }
        drop(tmp_guard);

        // Relaunch after the current process exits and releases its SingleInstance lock
        let pid = std::process::id();
        let flags = relaunch_flags();
        let mut sh = Command::new("sh");
        sh.args([
            "-c",
            "pid=\"$1\"; shift; i=0; while [ \"$i\" -lt 100 ] && kill -0 \"$pid\" 2>/dev/null; do sleep 0.1; i=$((i+1)); done; exec \"$@\"",
            "_",
            &pid.to_string(),
        ])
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
        let esc = |p: &Path| escape_ps_single_quoted(&p.to_string_lossy());
        let ps_script = format!(
            "$ErrorActionPreference = 'Stop'; \
             Wait-Process -Id {pid} -Timeout 15 -ErrorAction SilentlyContinue; \
             if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit 2 }}; \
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
        tmp_guard.disarm();
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (target_exe, new_binary);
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
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("vv1.2.0"), None);
        assert_eq!(parse_semver("invalid"), None);

        assert!(is_newer_version("1.0.0", "v1.1.0"));
        assert!(is_newer_version("1.1.0", "v1.1.1"));
        assert!(is_newer_version("1.2.0", "v1.10.0"));
        assert!(is_newer_version("1.2.0-rc1", "v1.2.0"));
        assert!(is_newer_version("1.2.0-rc.1", "v1.2.0-rc.2"));
        assert!(!is_newer_version("1.2.0", "v1.2.0-rc1"));
        assert!(!is_newer_version("1.1.0", "v1.1.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));

        assert!(validate_https_url(
            "https://github.com/br3ldDEV/ClearWave/releases",
            &["github.com"]
        )
        .is_ok());
        assert!(validate_https_url(
            "http://github.com/br3ldDEV/ClearWave/releases",
            &["github.com"]
        )
        .is_err());
        assert!(validate_https_url(
            "https://evil.example/clearwave.exe",
            &["github.com"]
        )
        .is_err());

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
