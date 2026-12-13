use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "linux")]
static TERMINATE_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns true if a termination signal (SIGINT/SIGTERM) was received on Linux.
#[cfg(target_os = "linux")]
pub fn terminate_requested() -> bool {
    TERMINATE_REQUESTED.load(Ordering::Relaxed)
}

#[cfg(not(target_os = "linux"))]
pub fn terminate_requested() -> bool {
    false
}

/// Installs SIGINT / SIGTERM handlers on Linux so the app can exit cleanly
/// and unload any virtual PulseAudio/PipeWire microphone modules.
#[cfg(target_os = "linux")]
pub fn install_signal_handlers() {
    extern "C" fn handle_signal(_sig: libc::c_int) {
        TERMINATE_REQUESTED.store(true, Ordering::SeqCst);
    }
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn install_signal_handlers() {}

/// Returns whether the current desktop session is running under Wayland.
#[cfg(target_os = "linux")]
pub fn is_wayland() -> bool {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        return true;
    }
    std::env::var("XDG_SESSION_TYPE")
        .map(|s| s.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
#[allow(dead_code)]
pub fn is_wayland() -> bool {
    false
}

/// Human-readable display/session tag for diagnostic reports.
pub fn session_label() -> &'static str {
    #[cfg(windows)]
    {
        "Windows"
    }
    #[cfg(target_os = "linux")]
    {
        if is_wayland() {
            "Wayland"
        } else if std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
            "X11"
        } else {
            "Headless"
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        std::env::consts::OS
    }
}

/// Returns the platform-appropriate per-user configuration directory for ClearWave.
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("ClearWave");
            }
        }
        PathBuf::from(".")
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("clearwave");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(".config").join("clearwave");
            }
        }
        PathBuf::from(".")
    }
}

/// Returns the user's Desktop directory (falling back to home directory).
pub fn desktop_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let desk = PathBuf::from(&profile).join("Desktop");
            if desk.is_dir() {
                return desk;
            }
            return PathBuf::from(profile);
        }
        PathBuf::from(".")
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg_desk) = std::env::var("XDG_DESKTOP_DIR") {
            let p = PathBuf::from(xdg_desk);
            if p.is_dir() {
                return p;
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                // Parse ~/.config/user-dirs.dirs to support localized Desktop names (e.g. "Рабочий стол")
                let cfg_base = std::env::var("XDG_CONFIG_HOME")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(&home).join(".config"));
                if let Ok(text) = std::fs::read_to_string(cfg_base.join("user-dirs.dirs")) {
                    for line in text.lines() {
                        let line = line.trim();
                        if let Some(rest) = line.strip_prefix("XDG_DESKTOP_DIR=") {
                            let val = rest.trim().trim_matches('"');
                            let expanded = if let Some(rel) = val.strip_prefix("$HOME/") {
                                PathBuf::from(&home).join(rel)
                            } else if val == "$HOME" {
                                PathBuf::from(&home)
                            } else {
                                PathBuf::from(val)
                            };
                            if expanded.is_dir() {
                                return expanded;
                            }
                        }
                    }
                }
                let desk = PathBuf::from(&home).join("Desktop");
                if desk.is_dir() {
                    return desk;
                }
                return PathBuf::from(home);
            }
        }
        PathBuf::from(".")
    }
}

/// Loads a crisp system sans-serif UI font with Cyrillic + Latin coverage.
pub fn load_system_ui_font() -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        std::fs::read(r"C:\Windows\Fonts\segoeui.ttf").ok()
    }
    #[cfg(target_os = "linux")]
    {
        const CANDIDATES: &[&str] = &[
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/truetype/ubuntu/Ubuntu-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/liberation-sans/LiberationSans-Regular.ttf",
            "/usr/share/fonts/cantarell/Cantarell-Regular.otf",
            "/usr/share/fonts/adobe-source-sans-pro/SourceSansPro-Regular.otf",
        ];
        for path in CANDIDATES {
            if let Ok(bytes) = std::fs::read(path) {
                return Some(bytes);
            }
        }
        // Fallback via fontconfig (covers NixOS, Guix, custom font setups, Fedora/Arch variants)
        if let Ok(out) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:lang=ru"])
            .output()
        {
            if out.status.success() {
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !path.is_empty() {
                    if let Ok(bytes) = std::fs::read(&path) {
                        return Some(bytes);
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Opens a URL or directory in the user's default browser / file manager.
#[cfg(windows)]
pub fn open_shell(target: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op = to_wide("open");
    let file = to_wide(target);
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

#[cfg(target_os = "linux")]
pub fn open_shell(target: &str) {
    use std::process::{Command, Stdio};
    let _ = Command::new("xdg-open")
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn open_shell(_target: &str) {}

// ── Autostart ───────────────────────────────────────────────────────────────

#[cfg(windows)]
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
#[cfg(windows)]
const APP_VALUE: &str = "ClearWave";

#[cfg(windows)]
pub fn autostart_get() -> bool {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(APP_VALUE);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
            != ERROR_SUCCESS
        {
            return false;
        }
        let res = RegQueryValueExW(
            hkey,
            val.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        RegCloseKey(hkey);
        res == ERROR_SUCCESS
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_file() -> Option<PathBuf> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("autostart").join("clearwave.desktop"))
}

#[cfg(target_os = "linux")]
pub fn autostart_get() -> bool {
    let Some(path) = linux_autostart_file() else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return false;
    };
    !text.lines().any(|l| {
        let t = l.trim();
        t.eq_ignore_ascii_case("Hidden=true")
            || t.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn autostart_get() -> bool {
    false
}

#[cfg(windows)]
pub fn autostart_set(enable: bool) {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };
    let subkey = to_wide(RUN_KEY);
    let val = to_wide(APP_VALUE);
    let mut hkey: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" --tray", exe.display());
                let wide = to_wide(&cmd);
                let byte_len = (wide.len() * 2) as u32;
                let _ = RegSetValueExW(
                    hkey,
                    val.as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    byte_len,
                );
            }
        } else {
            let _ = RegDeleteValueW(hkey, val.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

#[cfg(target_os = "linux")]
pub fn autostart_set(enable: bool) {
    let Some(path) = linux_autostart_file() else {
        return;
    };
    if enable {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let exe = std::env::var("APPIMAGE")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::current_exe().ok().map(|p| p.display().to_string()))
            .unwrap_or_else(|| "clearwave".to_string());
        let escaped = exe.replace('\\', "\\\\").replace('"', "\\\"");
        let desktop = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Version=1.0\n\
             Name=ClearWave\n\
             Comment=Ultra-low-latency microphone noise suppression\n\
             Exec=\"{escaped}\" --tray\n\
             Icon=clearwave\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;\n\
             StartupWMClass=ClearWave\n\
             X-GNOME-Autostart-enabled=true\n"
        );
        let _ = std::fs::write(path, desktop);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn autostart_set(_enable: bool) {}

// ── Single Instance Guard ───────────────────────────────────────────────────

/// Prevents launching duplicate instances of ClearWave.
#[cfg(windows)]
pub struct SingleInstance {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl SingleInstance {
    pub fn acquire() -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let name = to_wide("Global\\ClearWaveAppSingleInstanceMutex");
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(Self { handle: h })
        }
    }
}

#[cfg(windows)]
impl Drop for SingleInstance {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

#[cfg(target_os = "linux")]
pub struct SingleInstance {
    _file: std::fs::File,
}

#[cfg(target_os = "linux")]
impl SingleInstance {
    pub fn acquire() -> Option<Self> {
        use std::fs::OpenOptions;
        use std::os::unix::io::AsRawFd;

        let lock_dir = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);

        let uid = unsafe { libc::geteuid() };
        let lock_path = lock_dir.join(format!("clearwave-{uid}.lock"));

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .ok()?;

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return None;
        }
        Some(Self { _file: file })
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub struct SingleInstance;

#[cfg(not(any(windows, target_os = "linux")))]
impl SingleInstance {
    pub fn acquire() -> Option<Self> {
        Some(Self)
    }
}
